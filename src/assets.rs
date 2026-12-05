//! Everything the renderer needs that is generated instead of loaded:
//! procedural panel textures, the shared meshes, and the merged wall geometry.

use bevy::asset::RenderAssetUsages;
use bevy::image::ImageSampler;
use bevy::mesh::{Indices, PrimitiveTopology};
use bevy::prelude::*;
use bevy::render::render_resource::{Extent3d, TextureDimension, TextureFormat};

use crate::map;

#[derive(Resource, Clone)]
pub struct MeshBank {
    pub unit_box: Handle<Mesh>,
    pub sphere: Handle<Mesh>,
    /// Every wall face in the ship, merged into one mesh.
    pub walls: Handle<Mesh>,
}

#[derive(Resource, Clone)]
pub struct MaterialBank {
    pub wall: Handle<StandardMaterial>,
    pub floor: Handle<StandardMaterial>,
    pub ceiling: Handle<StandardMaterial>,
    pub alien_skin: Handle<StandardMaterial>,
    pub alien_eye: Handle<StandardMaterial>,
    pub cell: Handle<StandardMaterial>,
    pub pod: Handle<StandardMaterial>,
    pub battery: Handle<StandardMaterial>,
    pub can: Handle<StandardMaterial>,
    pub keycard: Handle<StandardMaterial>,
    pub door: Handle<StandardMaterial>,
    pub locker: Handle<StandardMaterial>,
}

/// Grimy metal panels: xorshift noise plus seam lines, written straight into an
/// Image. Same zero-asset trick as the sprite project.
fn panel_texture(size: u32, base: [f32; 3], seed: u32) -> Image {
    let mut rng = crate::audio::noise_state(seed);
    let mut data = vec![0u8; (size * size * 4) as usize];
    for y in 0..size {
        for x in 0..size {
            let n = rng();
            // darker blotches + panel seams every 16 px
            let seam = (x % 16 == 0) || (y % 16 == 0);
            let shade = (0.55 + n * 0.45) * if seam { 0.45 } else { 1.0 };
            let i = ((y * size + x) * 4) as usize;
            data[i] = (base[0] * shade) as u8;
            data[i + 1] = (base[1] * shade) as u8;
            data[i + 2] = (base[2] * shade) as u8;
            data[i + 3] = 255;
        }
    }
    let mut img = Image::new(
        Extent3d {
            width: size,
            height: size,
            depth_or_array_layers: 1,
        },
        TextureDimension::D2,
        data,
        TextureFormat::Rgba8UnormSrgb,
        // The GPU is the only reader: drop the CPU copy after upload.
        RenderAssetUsages::RENDER_WORLD,
    );
    img.sampler = ImageSampler::nearest();
    img
}

/// Merge every visible wall face into a single mesh.
///
/// Only faces that border open floor are emitted: a wall face buried inside a
/// block of wall can never be seen. That turns a 195-box wall (2_340 triangles,
/// 195 draw calls) into one mesh of a few hundred triangles and one draw call,
/// and it shrinks the flashlight's shadow pass by the same factor.
pub fn wall_mesh() -> Mesh {
    let mut positions: Vec<[f32; 3]> = Vec::new();
    let mut normals: Vec<[f32; 3]> = Vec::new();
    let mut uvs: Vec<[f32; 2]> = Vec::new();
    let mut indices: Vec<u32> = Vec::new();

    let half = map::SIZE * 0.5;
    let h = map::WALL_H;

    for r in 0..map::H {
        for c in 0..map::W {
            if !map::is_wall(c, r) {
                continue;
            }
            let (x, z) = map::cell_to_world(c, r);
            // Faces are emitted only where the neighbouring cell is open.
            // Corner order is counter-clockwise seen from outside the wall,
            // which is the winding the PBR pipeline expects.
            let (x0, x1, z0, z1) = (x - half, x + half, z - half, z + half);
            let mut face = |corners: [[f32; 3]; 4], normal: [f32; 3]| {
                let base = positions.len() as u32;
                for (i, corner) in corners.iter().enumerate() {
                    positions.push(*corner);
                    normals.push(normal);
                    uvs.push(match i {
                        0 => [0.0, 1.0],
                        1 => [1.0, 1.0],
                        2 => [1.0, 0.0],
                        _ => [0.0, 0.0],
                    });
                }
                indices.extend_from_slice(&[base, base + 1, base + 2, base, base + 2, base + 3]);
            };

            if !map::is_wall(c + 1, r) {
                face(
                    [[x1, 0.0, z1], [x1, 0.0, z0], [x1, h, z0], [x1, h, z1]],
                    [1.0, 0.0, 0.0],
                );
            }
            if !map::is_wall(c - 1, r) {
                face(
                    [[x0, 0.0, z0], [x0, 0.0, z1], [x0, h, z1], [x0, h, z0]],
                    [-1.0, 0.0, 0.0],
                );
            }
            if !map::is_wall(c, r + 1) {
                face(
                    [[x0, 0.0, z1], [x1, 0.0, z1], [x1, h, z1], [x0, h, z1]],
                    [0.0, 0.0, 1.0],
                );
            }
            if !map::is_wall(c, r - 1) {
                face(
                    [[x1, 0.0, z0], [x0, 0.0, z0], [x0, h, z0], [x1, h, z0]],
                    [0.0, 0.0, -1.0],
                );
            }
        }
    }

    let mut mesh = Mesh::new(
        PrimitiveTopology::TriangleList,
        RenderAssetUsages::default(),
    );
    mesh.insert_attribute(Mesh::ATTRIBUTE_POSITION, positions);
    mesh.insert_attribute(Mesh::ATTRIBUTE_NORMAL, normals);
    mesh.insert_attribute(Mesh::ATTRIBUTE_UV_0, uvs);
    mesh.insert_indices(Indices::U32(indices));
    mesh
}

pub fn build(
    images: &mut Assets<Image>,
    meshes: &mut Assets<Mesh>,
    materials: &mut Assets<StandardMaterial>,
) -> (MeshBank, MaterialBank) {
    let wall_tex = images.add(panel_texture(64, [150.0, 140.0, 132.0], 0x1FEA));
    let floor_tex = images.add(panel_texture(64, [120.0, 118.0, 118.0], 0xF100));
    let ceil_tex = images.add(panel_texture(64, [90.0, 88.0, 92.0], 0xC311));

    let mats = MaterialBank {
        wall: materials.add(StandardMaterial {
            base_color_texture: Some(wall_tex),
            perceptual_roughness: 0.85,
            ..default()
        }),
        floor: materials.add(StandardMaterial {
            base_color_texture: Some(floor_tex),
            perceptual_roughness: 0.95,
            ..default()
        }),
        ceiling: materials.add(StandardMaterial {
            base_color_texture: Some(ceil_tex),
            perceptual_roughness: 0.9,
            ..default()
        }),
        alien_skin: materials.add(StandardMaterial {
            base_color: Color::srgb(0.015, 0.015, 0.02),
            perceptual_roughness: 0.6,
            ..default()
        }),
        alien_eye: materials.add(StandardMaterial {
            base_color: Color::BLACK,
            emissive: LinearRgba::new(12.0, 0.15, 0.1, 1.0),
            ..default()
        }),
        cell: materials.add(StandardMaterial {
            base_color: Color::srgb(0.2, 0.9, 0.95),
            emissive: LinearRgba::new(0.5, 6.0, 7.0, 1.0),
            ..default()
        }),
        pod: materials.add(StandardMaterial {
            base_color: Color::srgb(0.35, 0.4, 0.45),
            metallic: 0.7,
            perceptual_roughness: 0.4,
            ..default()
        }),
        battery: materials.add(StandardMaterial {
            base_color: Color::srgb(0.9, 0.85, 0.2),
            emissive: LinearRgba::new(4.0, 3.5, 0.3, 1.0),
            ..default()
        }),
        can: materials.add(StandardMaterial {
            base_color: Color::srgb(0.55, 0.57, 0.6),
            metallic: 0.8,
            perceptual_roughness: 0.35,
            ..default()
        }),
        keycard: materials.add(StandardMaterial {
            base_color: Color::srgb(0.95, 0.2, 0.55),
            emissive: LinearRgba::new(5.0, 0.3, 2.0, 1.0),
            ..default()
        }),
        door: materials.add(StandardMaterial {
            base_color: Color::srgba(0.9, 0.1, 0.1, 0.35),
            emissive: LinearRgba::new(1.6, 0.05, 0.05, 1.0),
            alpha_mode: AlphaMode::Blend,
            ..default()
        }),
        locker: materials.add(StandardMaterial {
            base_color: Color::srgb(0.22, 0.3, 0.28),
            metallic: 0.5,
            perceptual_roughness: 0.55,
            ..default()
        }),
    };

    let mesh_bank = MeshBank {
        unit_box: meshes.add(Cuboid::new(1.0, 1.0, 1.0)),
        sphere: meshes.add(Sphere::new(0.5).mesh().uv(16, 12)),
        walls: meshes.add(wall_mesh()),
    };

    (mesh_bank, mats)
}

#[cfg(test)]
mod tests {
    use super::*;
    use bevy::mesh::VertexAttributeValues;

    fn exposed_faces() -> usize {
        let mut faces = 0;
        for r in 0..map::H {
            for c in 0..map::W {
                if map::is_wall(c, r) {
                    faces += [(1, 0), (-1, 0), (0, 1), (0, -1)]
                        .iter()
                        .filter(|&&(dc, dr)| !map::is_wall(c + dc, r + dr))
                        .count();
                }
            }
        }
        faces
    }

    #[test]
    fn wall_mesh_only_contains_visible_faces() {
        let mesh = wall_mesh();
        let positions = match mesh.attribute(Mesh::ATTRIBUTE_POSITION).unwrap() {
            VertexAttributeValues::Float32x3(v) => v,
            other => panic!("unexpected position format: {other:?}"),
        };
        let indices = match mesh.indices().unwrap() {
            Indices::U32(i) => i,
            other => panic!("unexpected index format: {other:?}"),
        };
        assert_eq!(positions.len(), exposed_faces() * 4);
        assert_eq!(indices.len(), exposed_faces() * 6);
        // Interior faces would make the wall mesh bigger than the box budget.
        assert!(positions.len() < (map::W * map::H) as usize * 24);
    }

    #[test]
    fn wall_triangles_face_outwards() {
        let mesh = wall_mesh();
        let positions = match mesh.attribute(Mesh::ATTRIBUTE_POSITION).unwrap() {
            VertexAttributeValues::Float32x3(v) => v,
            other => panic!("unexpected position format: {other:?}"),
        };
        let normals = match mesh.attribute(Mesh::ATTRIBUTE_NORMAL).unwrap() {
            VertexAttributeValues::Float32x3(v) => v,
            other => panic!("unexpected normal format: {other:?}"),
        };
        let indices = match mesh.indices().unwrap() {
            Indices::U32(i) => i,
            other => panic!("unexpected index format: {other:?}"),
        };
        // `as_chunks` needs a newer Rust than we want to require.
        #[allow(unknown_lints, clippy::chunks_exact_to_as_chunks)]
        for tri in indices.chunks_exact(3) {
            let a = Vec3::from(positions[tri[0] as usize]);
            let b = Vec3::from(positions[tri[1] as usize]);
            let c = Vec3::from(positions[tri[2] as usize]);
            let normal = Vec3::from(normals[tri[0] as usize]);
            let geometric = (b - a).cross(c - a);
            assert!(
                geometric.dot(normal) > 0.0,
                "triangle {tri:?} is wound backwards (normal {normal:?})"
            );
        }
    }
}
