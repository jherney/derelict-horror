//! The ship's layouts: hand-authored ASCII grids, each compiled into flat
//! arrays once, plus the spatial queries the game runs every frame.
//!
//! A layout never changes while a round runs, so the expensive parts are
//! precomputed: the wall grid is parsed into bytes, and every shortest-path
//! "first step" between open cells goes into a lookup table. A chase query is
//! then a bounds check and one array index, where it used to be a full
//! breadth-first search (two heap allocations) per frame.
//!
//! Every layout shares the same size, so only the contents of the grid change
//! between rounds. The free functions below query the currently selected
//! layout; `Layout` exposes the same queries for a specific one (the tests run
//! them over all of them).

use bevy::prelude::Vec2;
use std::collections::VecDeque;
use std::sync::LazyLock;
use std::sync::atomic::{AtomicUsize, Ordering};

pub const SIZE: f32 = 3.5; // world units per cell
pub const W: i32 = 15;
pub const H: i32 = 13;
pub const WALL_H: f32 = 3.0;

/// Tiles: `#` wall, `.` floor, `S` player start, `A` alien start, `C` power cell,
/// `E` escape pod, `B` flashlight battery, `T` throwable can, `L` locker (hiding
/// spot), `K` keycard, `D` security door. Everything except `#` is floor; the
/// door is only solid to the player, and only until the keycard is picked up.
/// Every layout needs exactly `CELLS_TO_WIN` power cells (a test in main.rs).
pub const MAPS: &[&[&str]] = &[
    &[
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
    ],
    &[
        "###############",
        "#S...#.....B..#",
        "#.##.#.###.##.#",
        "#.#L...#C#..T.#",
        "#.#.##.#.#.##.#",
        "#...#T.#.#..#.#",
        "#.###.##.####.#",
        "#..B#.A..L.#..#",
        "##.##.####.####",
        "#K......#..D..#",
        "#.##########.##",
        "#L.C.T..#C..E.#",
        "###############",
    ],
    &[
        "###############",
        "#S.#.....#C...#",
        "#..#.###.#.##.#",
        "#.##.#L#...#T.#",
        "#.L.....#####.#",
        "#.###.#...B...#",
        "#...#.###.###.#",
        "#.#.#...#.#T..#",
        "#.#.###.#.#####",
        "#B#K..#...D..C#",
        "#.####.##.#.#.#",
        "#L.A.T..C.#.E.#",
        "###############",
    ],
];

const CELL_COUNT: usize = (W * H) as usize;
const NO_STEP: u16 = u16::MAX;

/// One compiled layout.
pub struct Layout {
    /// Row-major copy of the source rows: '#' is solid, every other byte is floor.
    grid: [u8; CELL_COUNT],
    /// next[from * CELL_COUNT + to] is the cell to walk to from "from" on a
    /// shortest path to "to", or NO_STEP when "to" is unreachable. At 195 cells
    /// the table is 76 KiB of u16 and takes a few milliseconds to build.
    next: Box<[u16]>,
}

impl Layout {
    fn compile(rows: &[&str]) -> Layout {
        let mut grid = [b'#'; CELL_COUNT];
        for (r, row) in rows.iter().enumerate().take(H as usize) {
            for (c, byte) in row.bytes().enumerate().take(W as usize) {
                grid[r * W as usize + c] = byte;
            }
        }
        let mut layout = Layout {
            grid,
            next: Box::new([]),
        };
        let mut table = vec![NO_STEP; CELL_COUNT * CELL_COUNT];
        for r in 0..H {
            for c in 0..W {
                if layout.is_wall(c, r) {
                    continue;
                }
                let from = (c, r);
                let parent = layout.bfs(from);
                let base = idx(c, r) * CELL_COUNT;
                for tr in 0..H {
                    for tc in 0..W {
                        if layout.is_wall(tc, tr) || (tc, tr) == from {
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
        layout.next = table.into_boxed_slice();
        layout
    }

    pub fn cell(&self, c: i32, r: i32) -> char {
        if c < 0 || r < 0 || c >= W || r >= H {
            return '#';
        }
        self.grid[idx(c, r)] as char
    }

    /// The hot query of the whole game: one bounds check and one byte compare.
    #[inline]
    pub fn is_wall(&self, c: i32, r: i32) -> bool {
        if c < 0 || r < 0 || c >= W || r >= H {
            return true;
        }
        self.grid[idx(c, r)] == b'#'
    }

    /// Every cell holding tile `ch`, in row-major order.
    pub fn find_all(&self, ch: char) -> Vec<(i32, i32)> {
        self.open_cells_where(|c, r| self.cell(c, r) == ch)
    }

    /// Every non-wall cell, in row-major order.
    pub fn open_cells(&self) -> Vec<(i32, i32)> {
        self.open_cells_where(|c, r| !self.is_wall(c, r))
    }

    fn open_cells_where(&self, keep: impl Fn(i32, i32) -> bool) -> Vec<(i32, i32)> {
        (0..H)
            .flat_map(|r| (0..W).map(move |c| (c, r)))
            .filter(|&(c, r)| keep(c, r))
            .collect()
    }

    /// The non-wall cells directly north, south, east and west of a cell.
    pub fn open_neighbors(&self, c: i32, r: i32) -> Vec<(i32, i32)> {
        [(1, 0), (-1, 0), (0, 1), (0, -1)]
            .into_iter()
            .map(|(dc, dr)| (c + dc, r + dr))
            .filter(|&(nc, nr)| !self.is_wall(nc, nr))
            .collect()
    }

    /// Shortest-path parent of every open cell reachable from "from"
    /// (None for "from" itself and for unreachable cells).
    pub fn bfs(&self, from: (i32, i32)) -> Vec<Option<(i32, i32)>> {
        let mut parent = vec![None; CELL_COUNT];
        let mut seen = [false; CELL_COUNT];
        let mut queue = VecDeque::from([from]);
        seen[idx(from.0, from.1)] = true;
        while let Some((c, r)) = queue.pop_front() {
            for n in self.open_neighbors(c, r) {
                if seen[idx(n.0, n.1)] {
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
    pub fn next_step(&self, from: (i32, i32), to: (i32, i32)) -> (i32, i32) {
        if from == to || self.is_wall(from.0, from.1) || self.is_wall(to.0, to.1) {
            return from;
        }
        let step = self.next[idx(from.0, from.1) * CELL_COUNT + idx(to.0, to.1)];
        if step == NO_STEP {
            from
        } else {
            let cell = step as i32;
            (cell % W, cell / W)
        }
    }
}

static LAYOUTS: LazyLock<Vec<Layout>> =
    LazyLock::new(|| MAPS.iter().map(|rows| Layout::compile(rows)).collect());

/// Index into MAPS of the layout the free functions below query.
static CURRENT: AtomicUsize = AtomicUsize::new(0);

pub fn count() -> usize {
    MAPS.len()
}

/// Index of the selected layout (0-based).
pub fn current() -> usize {
    CURRENT.load(Ordering::Relaxed)
}

/// The layout the game is currently played on.
pub fn layout() -> &'static Layout {
    &LAYOUTS[current().min(MAPS.len() - 1)]
}

/// Build every layout's tables up front so the first chase does not pay for
/// them mid-frame.
pub fn warm() {
    LazyLock::force(&LAYOUTS);
}

/// Parse a `DERELICT_MAP` value: a 1-based layout number within range.
pub fn parse_choice(value: Option<&str>) -> Option<usize> {
    let n: usize = value?.trim().parse().ok()?;
    (1..=MAPS.len()).contains(&n).then(|| n - 1)
}

/// splitmix64, so nearby seeds (timestamps) spread out.
fn splitmix(seed: u64) -> u64 {
    let mut z = seed.wrapping_add(0x9E37_79B9_7F4A_7C15);
    z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
    z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
    z ^ (z >> 31)
}

/// The layout for the next round: the forced one if any, otherwise a
/// pseudo-random one from `seed`. With a `current` layout (a restart) it picks a
/// different one when possible; without (first round) any layout is fair game.
pub fn pick(forced: Option<usize>, seed: u64, current: Option<usize>) -> usize {
    if let Some(i) = forced {
        return i;
    }
    let n = MAPS.len();
    let Some(current) = current else {
        return (splitmix(seed) % n as u64) as usize;
    };
    if n < 2 {
        return 0;
    }
    let skip = (splitmix(seed) % (n as u64 - 1)) as usize;
    // Pick among the other layouts so a restart always changes the ship.
    (current + 1 + skip) % n
}

/// Select the layout for the next round and make it current. `DERELICT_MAP=<n>`
/// (1-based) pins it; otherwise it is random from the clock, and a restart
/// never repeats the previous ship. Returns the index. Call before building
/// anything that reads the grid.
pub fn select_next(restart: bool) -> usize {
    let forced = parse_choice(std::env::var("DERELICT_MAP").ok().as_deref());
    let chosen = pick(forced, clock_seed(), restart.then(current));
    CURRENT.store(chosen, Ordering::Relaxed);
    chosen
}

/// Nanoseconds since the epoch. `SystemTime::now` panics on wasm32, so there
/// the seed is a counter: layouts still rotate on restart, just not randomly.
#[cfg(not(target_arch = "wasm32"))]
fn clock_seed() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_nanos() as u64)
        .unwrap_or(0)
}

#[cfg(target_arch = "wasm32")]
fn clock_seed() -> u64 {
    static TICKS: AtomicUsize = AtomicUsize::new(0);
    TICKS.fetch_add(1, Ordering::Relaxed) as u64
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
    layout().cell(c, r)
}

#[inline]
pub fn is_wall(c: i32, r: i32) -> bool {
    layout().is_wall(c, r)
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
    layout().find_all(ch)
}

/// Open cells next to (c, r) on the current layout (for vents and the like).
#[allow(dead_code)]
pub fn open_neighbors(c: i32, r: i32) -> Vec<(i32, i32)> {
    layout().open_neighbors(c, r)
}

pub fn next_step(from: (i32, i32), to: (i32, i32)) -> (i32, i32) {
    layout().next_step(from, to)
}

/// True when nothing solid stands between "a" and "b" on the XZ plane.
///
/// Walks the grid cell by cell (Amanatides & Woo), so it visits exactly the
/// cells the sight line crosses: it cannot tunnel between two sampled points,
/// and a long sight line costs ~15 lookups instead of ~30 samples.
pub fn has_los(a: Vec2, b: Vec2) -> bool {
    has_los_in(layout(), a, b)
}

/// `has_los` on a specific layout.
pub fn has_los_in(l: &Layout, a: Vec2, b: Vec2) -> bool {
    if !a.is_finite() || !b.is_finite() {
        return false;
    }
    // Cast the ray from a canonical end. Floating-point rounding in the
    // boundary parameters could otherwise make A see B while B cannot see A,
    // which would let the alien cheat around corners.
    if (a.x, a.y) <= (b.x, b.y) {
        los_ordered(l, a, b)
    } else {
        los_ordered(l, b, a)
    }
}

fn los_ordered(l: &Layout, a: Vec2, b: Vec2) -> bool {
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
        if l.is_wall(c, r) {
            return false;
        }
        if cross_u && cross_v && (l.is_wall(c - step_u, r) || l.is_wall(c, r - step_v)) {
            return false;
        }
    }
    false
}

#[cfg(test)]
mod tests {
    use super::*;

    const DIRS: [(i32, i32); 4] = [(1, 0), (-1, 0), (0, 1), (0, -1)];

    /// Every layout, compiled, with its 1-based number for failure messages.
    fn all() -> impl Iterator<Item = (usize, &'static Layout)> {
        LAYOUTS.iter().enumerate().map(|(i, l)| (i + 1, l))
    }

    fn wcell(c: i32, r: i32) -> Vec2 {
        let (x, z) = cell_to_world(c, r);
        Vec2::new(x, z)
    }

    #[test]
    fn there_are_several_layouts() {
        assert!(count() >= 3, "want at least three ships to play");
        assert_eq!(LAYOUTS.len(), MAPS.len());
    }

    #[test]
    fn layouts_are_well_formed() {
        for (n, rows) in MAPS.iter().enumerate() {
            assert_eq!(rows.len(), H as usize, "map {} has the wrong number of rows", n + 1);
            for (r, row) in rows.iter().enumerate() {
                assert_eq!(row.len(), W as usize, "map {} row {r} is {} chars", n + 1, row.len());
                assert!(
                    row.bytes()
                        .all(|b| b == b'#' || b == b'.' || b"SACEBTLKD".contains(&b)),
                    "map {} row {r} contains an unknown tile",
                    n + 1
                );
                if r == 0 || r == rows.len() - 1 {
                    assert!(row.bytes().all(|b| b == b'#'), "map {} border is open", n + 1);
                }
                assert!(
                    row.starts_with('#') && row.ends_with('#'),
                    "map {} row {r} border is open",
                    n + 1
                );
            }
        }
    }

    #[test]
    fn every_layout_has_one_start_one_alien_one_pod() {
        for (n, l) in all() {
            for ch in ['S', 'A', 'E'] {
                assert_eq!(l.find_all(ch).len(), 1, "map {n} needs exactly one '{ch}'");
            }
        }
    }

    #[test]
    fn every_open_cell_is_reachable_from_spawn() {
        for (n, l) in all() {
            let start = l.find_all('S')[0];
            let parent = l.bfs(start);
            for (c, r) in l.open_cells() {
                assert!(
                    (c, r) == start || parent[idx(c, r)].is_some(),
                    "map {n}: open cell {:?} is sealed off from spawn",
                    (c, r)
                );
            }
        }
    }

    /// Cells reachable from the player's start when security doors count as
    /// solid, i.e. everything the player can touch before finding the keycard.
    fn reachable_without_keycard(l: &Layout) -> Vec<(i32, i32)> {
        let start = l.find_all('S')[0];
        let mut seen = vec![start];
        let mut queue = VecDeque::from([start]);
        while let Some((c, r)) = queue.pop_front() {
            for n in l.open_neighbors(c, r) {
                if l.cell(n.0, n.1) == 'D' || seen.contains(&n) {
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
        for (n, l) in all() {
            let open = reachable_without_keycard(l);
            assert!(!l.find_all('D').is_empty(), "map {n} has no security door");
            for key in l.find_all('K') {
                assert!(open.contains(&key), "map {n}: keycard {key:?} is behind the door");
            }
            for pod in l.find_all('E') {
                assert!(
                    !open.contains(&pod),
                    "map {n}: the pod is reachable without a keycard"
                );
            }
            // The door must hide at least one power cell, or it gates nothing but the pod.
            assert!(
                l.find_all('C').iter().any(|c| !open.contains(c)),
                "map {n}: no power cell behind the door"
            );
            assert!(
                l.find_all('C').iter().filter(|c| open.contains(c)).count() >= 1,
                "map {n}: no power cell outside the door"
            );
        }
    }

    #[test]
    fn every_pickup_and_locker_sits_on_open_floor_with_a_wall_for_lockers() {
        for (n, l) in all() {
            for ch in ['B', 'T', 'K', 'C'] {
                let tiles = l.find_all(ch);
                assert!(!tiles.is_empty(), "map {n} has no '{ch}' tile");
                for (c, r) in tiles {
                    assert!(!l.is_wall(c, r), "map {n}: '{ch}' sits in a wall");
                    assert!(
                        !l.open_neighbors(c, r).is_empty(),
                        "map {n}: '{ch}' at {:?} is boxed in",
                        (c, r)
                    );
                }
            }
            let lockers = l.find_all('L');
            assert!(lockers.len() >= 3, "map {n}: too few hiding spots");
            for (c, r) in lockers {
                let walls = DIRS
                    .iter()
                    .filter(|&&(dc, dr)| l.is_wall(c + dc, r + dr))
                    .count();
                assert!(walls >= 1, "map {n}: locker at {:?} has no wall to stand against", (c, r));
                assert!(
                    walls < 4,
                    "map {n}: locker at {:?} is walled in",
                    (c, r)
                );
            }
        }
    }

    #[test]
    fn the_alien_does_not_start_in_the_players_sight() {
        for (n, l) in all() {
            let (s, a) = (l.find_all('S')[0], l.find_all('A')[0]);
            assert!(
                !has_los_in(l, wcell(s.0, s.1), wcell(a.0, a.1)),
                "map {n}: the alien starts in view of the player"
            );
        }
    }

    #[test]
    fn next_step_always_moves_one_cell_closer() {
        for (n, l) in all() {
            let cells = l.open_cells();
            // Distance to "to" for every cell, reconstructed from one BFS per target.
            for &to in &cells {
                let parent = l.bfs(to);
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
                        assert_eq!(l.next_step(from, to), to, "stay put when already there");
                        continue;
                    }
                    let step = l.next_step(from, to);
                    let d = (step.0 - from.0).abs() + (step.1 - from.1).abs();
                    assert_eq!(d, 1, "map {n}: next_step({from:?}, {to:?}) = {step:?} is not adjacent");
                    assert!(!l.is_wall(step.0, step.1), "next_step walked into a wall");
                    assert!(
                        dist[idx(step.0, step.1)] + 1 == dist[idx(from.0, from.1)],
                        "map {n}: next_step({from:?}, {to:?}) = {step:?} does not get closer"
                    );
                }
            }
        }
    }

    #[test]
    fn solid_cells_are_impassable_and_stay_put() {
        for (n, l) in all() {
            assert!(l.is_wall(0, 0), "map {n}: border should be solid");
            assert!(l.is_wall(-1, 5), "out of bounds counts as solid");
            assert!(l.is_wall(W, 5));
            assert_eq!(l.next_step((0, 0), (1, 1)), (0, 0), "never leave a wall");
            let start = l.find_all('S')[0];
            assert_eq!(l.next_step(start, (0, 0)), start, "unreachable target stays put");
        }
    }

    #[test]
    fn sight_lines_are_symmetric_and_blocked_by_walls() {
        for (n, l) in all() {
            let cells = l.open_cells();
            for &a in &cells {
                for &b in &cells {
                    let ab = has_los_in(l, wcell(a.0, a.1), wcell(b.0, b.1));
                    let ba = has_los_in(l, wcell(b.0, b.1), wcell(a.0, a.1));
                    assert_eq!(ab, ba, "map {n}: line of sight must not depend on direction");
                }
            }

            // Any two open cells on one row with a wall between them are blocked.
            let mut checked = 0;
            for r in 0..H {
                for a in 0..W {
                    for b in (a + 2)..W {
                        if l.is_wall(a, r) || l.is_wall(b, r) {
                            continue;
                        }
                        if ((a + 1)..b).any(|c| l.is_wall(c, r)) {
                            assert!(!has_los_in(l, wcell(a, r), wcell(b, r)));
                            checked += 1;
                        }
                    }
                }
            }
            assert!(checked > 0, "map {n} has no wall to test against");
        }
    }

    #[test]
    fn adjacent_open_cells_can_see_each_other() {
        for (n, l) in all() {
            for (c, r) in l.open_cells() {
                for (nc, nr) in l.open_neighbors(c, r) {
                    assert!(
                        has_los_in(l, wcell(c, r), wcell(nc, nr)),
                        "map {n}: neighbours cannot see each other"
                    );
                }
                assert!(has_los_in(l, wcell(c, r), wcell(c, r)), "a cell sees itself");
            }
        }
    }

    #[test]
    fn invalid_coordinates_are_not_visible() {
        assert!(!has_los(Vec2::new(f32::NAN, 0.0), Vec2::ZERO));
        assert!(!has_los(Vec2::ZERO, Vec2::new(f32::INFINITY, 0.0)));
    }

    #[test]
    fn map_choice_parses_one_based_and_rejects_junk() {
        assert_eq!(parse_choice(Some("1")), Some(0));
        assert_eq!(parse_choice(Some(" 2 ")), Some(1));
        assert_eq!(parse_choice(Some(&count().to_string())), Some(count() - 1));
        for bad in [None, Some("0"), Some("-1"), Some("x"), Some(""), Some("999")] {
            assert_eq!(parse_choice(bad), None, "{bad:?}");
        }
    }

    #[test]
    fn pick_honours_the_override_and_always_changes_the_ship() {
        assert_eq!(pick(Some(1), 42, Some(0)), 1);
        assert!((0..50).all(|s| pick(None, s, None) < count()));
        for current in 0..count() {
            let mut seen = vec![false; count()];
            for seed in 0..200 {
                let next = pick(None, seed, Some(current));
                assert!(next < count());
                assert_ne!(next, current, "a restart should change the layout");
                seen[next] = true;
            }
            assert!(
                seen.iter().enumerate().all(|(i, &s)| s || i == current),
                "every other layout should come up"
            );
        }
    }
}
