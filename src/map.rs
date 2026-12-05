//! The ship's layout: a hand-authored ASCII grid compiled into flat arrays
//! once, plus the spatial queries the game runs every frame.
//!
//! Nothing here changes at runtime, so the expensive parts are precomputed:
//! the wall grid is parsed into bytes, and every shortest-path "first step"
//! between open cells goes into a lookup table. A chase query is then a bounds
//! check and one array index, where it used to be a full breadth-first search
//! (two heap allocations) per frame.

use bevy::prelude::Vec2;
use std::collections::VecDeque;
use std::sync::LazyLock;

pub const SIZE: f32 = 3.5; // world units per cell
pub const W: i32 = 15;
pub const H: i32 = 13;
pub const WALL_H: f32 = 3.0;

/// Tiles: `#` wall, `.` floor, `S` player start, `A` alien start, `C` power cell,
/// `E` escape pod, `B` flashlight battery, `T` throwable can, `L` locker (hiding
/// spot), `K` keycard, `D` security door. Everything except `#` is floor; the
/// door is only solid to the player, and only until the keycard is picked up.
pub const CELLS: &[&str] = &[
    "###############",
    "#S....#...C...#",
    "#.###.#.#####.#",
    "#T..#L#..L#.B.#",
    "###.#.###.#.###",
    "#...#..B.T#.#T#",
    "#.#######.#...#",
    "#C.#......#####",
    "#..#.A#.#.D.C.#",
    "##.#.##L###...#",
    "#LB#..K.####..#",
    "#.#####.####.E#",
    "###############",
];

const CELL_COUNT: usize = (W * H) as usize;
const NO_STEP: u16 = u16::MAX;

/// Row-major copy of CELLS: '#' is solid, every other byte is floor.
static GRID: LazyLock<[u8; CELL_COUNT]> = LazyLock::new(|| {
    let mut grid = [b'#'; CELL_COUNT];
    for (r, row) in CELLS.iter().enumerate() {
        for (c, byte) in row.bytes().enumerate().take(W as usize) {
            grid[r * W as usize + c] = byte;
        }
    }
    grid
});

/// NEXT_STEP[from * CELL_COUNT + to] is the cell to walk to from "from" on a
/// shortest path to "to", or NO_STEP when "to" is unreachable.
///
/// The map is 195 cells, so the whole table is 76 KiB of u16 and costs a few
/// milliseconds to build at startup.
static NEXT_STEP: LazyLock<Box<[u16]>> = LazyLock::new(|| {
    let mut table = vec![NO_STEP; CELL_COUNT * CELL_COUNT];
    for r in 0..H {
        for c in 0..W {
            if is_wall(c, r) {
                continue;
            }
            let from = (c, r);
            let parent = bfs(from);
            let base = idx(c, r) * CELL_COUNT;
            for tr in 0..H {
                for tc in 0..W {
                    if is_wall(tc, tr) || (tc, tr) == from {
                        continue;
                    }
                    // Walk the BFS tree back until we reach the cell that
                    // sits directly after "from"; that is the step to take.
                    let mut cell = (tc, tr);
                    loop {
                        match parent[idx(cell.0, cell.1)] {
                            Some(p) if p == from => {
                                table[base + idx(tc, tr)] = idx(cell.0, cell.1) as u16;
                                break;
                            }
                            Some(p) => cell = p,
                            None => break, // unreachable: leave NO_STEP
                        }
                    }
                }
            }
        }
    }
    table.into_boxed_slice()
});

/// Build the precomputed tables up front so the first chase does not pay for
/// them mid-frame.
pub fn warm() {
    LazyLock::force(&GRID);
    LazyLock::force(&NEXT_STEP);
}

#[inline]
pub fn idx(c: i32, r: i32) -> usize {
    (r * W + c) as usize
}

/// World coordinate -> continuous cell coordinate (cell "c" is centred on c).
#[inline]
fn to_cell(x: f32, count: i32) -> f32 {
    x / SIZE + (count as f32 - 1.0) * 0.5
}

/// The cell that contains a continuous cell coordinate.
#[inline]
fn containing(u: f32) -> i32 {
    (u + 0.5).floor() as i32
}

pub fn cell(c: i32, r: i32) -> char {
    if c < 0 || r < 0 || c >= W || r >= H {
        return '#';
    }
    GRID[idx(c, r)] as char
}

/// The hot query of the whole game: one bounds check and one byte compare.
#[inline]
pub fn is_wall(c: i32, r: i32) -> bool {
    if c < 0 || r < 0 || c >= W || r >= H {
        return true;
    }
    GRID[idx(c, r)] == b'#'
}

/// True when the world position lies in a security-door cell.
pub fn is_door_at_world(x: f32, z: f32) -> bool {
    let (c, r) = world_to_cell(x, z);
    cell(c, r) == 'D'
}

pub fn world_to_cell(x: f32, z: f32) -> (i32, i32) {
    (containing(to_cell(x, W)), containing(to_cell(z, H)))
}

pub fn cell_to_world(c: i32, r: i32) -> (f32, f32) {
    (
        (c as f32 - (W as f32 - 1.0) * 0.5) * SIZE,
        (r as f32 - (H as f32 - 1.0) * 0.5) * SIZE,
    )
}

pub fn is_wall_at_world(x: f32, z: f32) -> bool {
    let (c, r) = world_to_cell(x, z);
    is_wall(c, r)
}

pub fn find_all(ch: char) -> Vec<(i32, i32)> {
    let mut out = Vec::new();
    for r in 0..H {
        for c in 0..W {
            if cell(c, r) == ch {
                out.push((c, r));
            }
        }
    }
    out
}

/// Shortest-path parent of every open cell reachable from "from"
/// (None for "from" itself and for unreachable cells).
pub fn bfs(from: (i32, i32)) -> Vec<Option<(i32, i32)>> {
    let mut parent = vec![None; CELL_COUNT];
    let mut seen = [false; CELL_COUNT];
    let mut queue = VecDeque::from([from]);
    seen[idx(from.0, from.1)] = true;
    while let Some((c, r)) = queue.pop_front() {
        for (dc, dr) in [(1, 0), (-1, 0), (0, 1), (0, -1)] {
            let n = (c + dc, r + dr);
            if is_wall(n.0, n.1) || seen[idx(n.0, n.1)] {
                continue;
            }
            seen[idx(n.0, n.1)] = true;
            parent[idx(n.0, n.1)] = Some((c, r));
            queue.push_back(n);
        }
    }
    parent
}

/// First cell after "from" on a shortest path to "to". Stays put if the
/// target is unreachable, solid, or already here.
pub fn next_step(from: (i32, i32), to: (i32, i32)) -> (i32, i32) {
    if from == to || is_wall(from.0, from.1) || is_wall(to.0, to.1) {
        return from;
    }
    let step = NEXT_STEP[idx(from.0, from.1) * CELL_COUNT + idx(to.0, to.1)];
    if step == NO_STEP {
        from
    } else {
        let cell = step as i32;
        (cell % W, cell / W)
    }
}

/// True when nothing solid stands between "a" and "b" on the XZ plane.
///
/// Walks the grid cell by cell (Amanatides & Woo), so it visits exactly the
/// cells the sight line crosses: it cannot tunnel between two sampled points,
/// and a long sight line costs ~15 lookups instead of ~30 samples.
pub fn has_los(a: Vec2, b: Vec2) -> bool {
    if !a.is_finite() || !b.is_finite() {
        return false;
    }
    // Cast the ray from a canonical end. Floating-point rounding in the
    // boundary parameters could otherwise make A see B while B cannot see A,
    // which would let the alien cheat around corners.
    if (a.x, a.y) <= (b.x, b.y) {
        los_ordered(a, b)
    } else {
        los_ordered(b, a)
    }
}

fn los_ordered(a: Vec2, b: Vec2) -> bool {
    let (u0, v0) = (to_cell(a.x, W), to_cell(a.y, H));
    let (du, dv) = ((b.x - a.x) / SIZE, (b.y - a.y) / SIZE);
    let start = (containing(u0), containing(v0));
    let end = (containing(u0 + du), containing(v0 + dv));
    if start == end {
        return true;
    }

    // Parameter at which the ray crosses the next cell boundary on each axis.
    let (step_u, delta_u, mut max_u) = if du > 0.0 {
        (1, 1.0 / du, (start.0 as f32 + 0.5 - u0) / du)
    } else if du < 0.0 {
        (-1, -1.0 / du, (start.0 as f32 - 0.5 - u0) / du)
    } else {
        (0, f32::INFINITY, f32::INFINITY)
    };
    let (step_v, delta_v, mut max_v) = if dv > 0.0 {
        (1, 1.0 / dv, (start.1 as f32 + 0.5 - v0) / dv)
    } else if dv < 0.0 {
        (-1, -1.0 / dv, (start.1 as f32 - 0.5 - v0) / dv)
    } else {
        (0, f32::INFINITY, f32::INFINITY)
    };

    let (mut c, mut r) = start;
    // No straight line can cross more cells than this.
    for _ in 0..(W + H) {
        // Equal parameters mean the ray passes exactly through a cell corner.
        // Stepping both axes keeps the traversal independent of which end the
        // ray is cast from, and a diagonal sees through a gap only if both
        // cells it squeezes past are open.
        let cross_u = max_u <= max_v;
        let cross_v = max_v <= max_u;
        if cross_u {
            c += step_u;
            max_u += delta_u;
        }
        if cross_v {
            r += step_v;
            max_v += delta_v;
        }
        if (c, r) == end {
            return true;
        }
        if is_wall(c, r) {
            return false;
        }
        if cross_u && cross_v && (is_wall(c - step_u, r) || is_wall(c, r - step_v)) {
            return false;
        }
    }
    false
}

#[cfg(test)]
mod tests {
    use super::*;

    fn open_cells() -> Vec<(i32, i32)> {
        (0..H)
            .flat_map(|r| (0..W).map(move |c| (c, r)))
            .filter(|&(c, r)| !is_wall(c, r))
            .collect()
    }

    #[test]
    fn layout_is_well_formed() {
        assert_eq!(CELLS.len(), H as usize, "map has the wrong number of rows");
        for (r, row) in CELLS.iter().enumerate() {
            assert_eq!(row.len(), W as usize, "row {r} is {} chars", row.len());
            assert!(
                row.bytes()
                    .all(|b| b == b'#' || b == b'.' || b"SACEBTLKD".contains(&b)),
                "row {r} contains an unknown tile"
            );
        }
    }

    #[test]
    fn every_open_cell_is_reachable_from_spawn() {
        let start = find_all('S')[0];
        let parent = bfs(start);
        for r in 0..H {
            for c in 0..W {
                if !is_wall(c, r) {
                    assert!(
                        (c, r) == start || parent[idx(c, r)].is_some(),
                        "open cell {:?} is sealed off from spawn",
                        (c, r)
                    );
                }
            }
        }
    }

    /// Cells reachable from the player's start when security doors count as
    /// solid, i.e. everything the player can touch before finding the keycard.
    fn reachable_without_keycard() -> Vec<(i32, i32)> {
        let start = find_all('S')[0];
        let mut seen = vec![start];
        let mut queue = VecDeque::from([start]);
        while let Some((c, r)) = queue.pop_front() {
            for (dc, dr) in [(1, 0), (-1, 0), (0, 1), (0, -1)] {
                let n = (c + dc, r + dr);
                if is_wall(n.0, n.1) || cell(n.0, n.1) == 'D' || seen.contains(&n) {
                    continue;
                }
                seen.push(n);
                queue.push_back(n);
            }
        }
        seen
    }

    #[test]
    fn the_keycard_is_reachable_but_the_pod_wing_is_locked() {
        let open = reachable_without_keycard();
        assert!(!find_all('D').is_empty(), "map has no security door");
        for key in find_all('K') {
            assert!(open.contains(&key), "keycard {key:?} is behind the door");
        }
        for pod in find_all('E') {
            assert!(!open.contains(&pod), "the pod is reachable without a keycard");
        }
        // The door must hide at least one power cell, or it gates nothing but the pod.
        assert!(find_all('C').iter().any(|c| !open.contains(c)));
        // Everything outside the door wing holds enough to be worth the trip.
        assert!(find_all('C').iter().filter(|c| open.contains(c)).count() >= 1);
    }

    #[test]
    fn every_pickup_and_locker_sits_on_open_floor_with_a_wall_for_lockers() {
        for ch in ['B', 'T', 'K'] {
            assert!(!find_all(ch).is_empty(), "map has no '{ch}' tile");
        }
        let lockers = find_all('L');
        assert!(lockers.len() >= 3, "too few hiding spots");
        for (c, r) in lockers {
            let walls = [(1, 0), (-1, 0), (0, 1), (0, -1)]
                .iter()
                .filter(|&&(dc, dr)| is_wall(c + dc, r + dr))
                .count();
            assert!(walls >= 1, "locker at {:?} has no wall to stand against", (c, r));
        }
    }

    #[test]
    fn next_step_always_moves_one_cell_closer() {
        let cells = open_cells();
        // Distance to "to" for every cell, reconstructed from one BFS per target.
        for &to in &cells {
            let parent = bfs(to);
            let mut dist = vec![u32::MAX; CELL_COUNT];
            for &from in &cells {
                let mut cur = from;
                let mut d = 0;
                while cur != to {
                    match parent[idx(cur.0, cur.1)] {
                        Some(p) => {
                            cur = p;
                            d += 1;
                        }
                        None => {
                            d = u32::MAX;
                            break;
                        }
                    }
                }
                dist[idx(from.0, from.1)] = d;
            }

            for &from in &cells {
                if from == to {
                    assert_eq!(next_step(from, to), to, "stay put when already there");
                    continue;
                }
                let step = next_step(from, to);
                let d = (step.0 - from.0).abs() + (step.1 - from.1).abs();
                assert_eq!(
                    d, 1,
                    "next_step({from:?}, {to:?}) = {step:?} is not adjacent"
                );
                assert!(!is_wall(step.0, step.1), "next_step walked into a wall");
                assert!(
                    dist[idx(step.0, step.1)] + 1 == dist[idx(from.0, from.1)],
                    "next_step({from:?}, {to:?}) = {step:?} does not get closer"
                );
            }
        }
    }

    #[test]
    fn solid_cells_are_impassable_and_stay_put() {
        assert!(is_wall(0, 0), "map border should be solid");
        assert!(is_wall(-1, 5), "out of bounds counts as solid");
        assert!(is_wall(W, 5));
        assert_eq!(
            next_step((5, 5), (0, 0)),
            (5, 5),
            "unreachable target stays put"
        );
        assert_eq!(next_step((0, 0), (1, 1)), (0, 0), "never leave a wall");
    }

    #[test]
    fn sight_lines_are_symmetric_and_blocked_by_walls() {
        let cells = open_cells();
        for &a in &cells {
            let (ax, az) = cell_to_world(a.0, a.1);
            for &b in &cells {
                let (bx, bz) = cell_to_world(b.0, b.1);
                let ab = has_los(Vec2::new(ax, az), Vec2::new(bx, bz));
                let ba = has_los(Vec2::new(bx, bz), Vec2::new(ax, az));
                assert_eq!(ab, ba, "line of sight must not depend on direction");
            }
        }

        // Any two open cells on one row with a wall between them are blocked.
        let mut checked = 0;
        for r in 0..H {
            for a in 0..W {
                for b in (a + 2)..W {
                    if is_wall(a, r) || is_wall(b, r) {
                        continue;
                    }
                    if ((a + 1)..b).any(|c| is_wall(c, r)) {
                        let (ax, az) = cell_to_world(a, r);
                        let (bx, bz) = cell_to_world(b, r);
                        assert!(!has_los(Vec2::new(ax, az), Vec2::new(bx, bz)));
                        checked += 1;
                    }
                }
            }
        }
        assert!(checked > 0, "map has no wall to test against");
    }

    #[test]
    fn adjacent_open_cells_can_see_each_other() {
        for &(c, r) in &open_cells() {
            let (x, z) = cell_to_world(c, r);
            for (dc, dr) in [(1, 0), (-1, 0), (0, 1), (0, -1)] {
                if is_wall(c + dc, r + dr) {
                    continue;
                }
                let (nx, nz) = cell_to_world(c + dc, r + dr);
                assert!(has_los(Vec2::new(x, z), Vec2::new(nx, nz)));
            }
            assert!(
                has_los(Vec2::new(x, z), Vec2::new(x, z)),
                "a cell sees itself"
            );
        }
    }

    #[test]
    fn invalid_coordinates_are_not_visible() {
        assert!(!has_los(Vec2::new(f32::NAN, 0.0), Vec2::ZERO));
        assert!(!has_los(Vec2::ZERO, Vec2::new(f32::INFINITY, 0.0)));
    }
}
