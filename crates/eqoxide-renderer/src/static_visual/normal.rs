use anyhow::{ensure, Result};
use bevy_mikktspace::{Geometry, TangentSpace};
use eqoxide_assets::static_visual::StaticMesh;
use std::collections::BTreeMap;

pub(super) const MAX_MAPPED_CORNERS: usize = 1_000_000;
const MAX_COINCIDENT_CORNERS: usize = 128;

struct Corners<'a> {
    mesh: &'a StaticMesh,
    indices: &'a [u32],
    tangents: Vec<[f32; 4]>,
}

impl Corners<'_> {
    fn index(&self, face: usize, corner: usize) -> usize {
        self.indices[face * 3 + corner] as usize
    }
}

impl Geometry for Corners<'_> {
    fn num_faces(&self) -> usize {
        self.indices.len() / 3
    }
    fn num_vertices_of_face(&self, _: usize) -> usize {
        3
    }
    fn position(&self, face: usize, vertex: usize) -> [f32; 3] {
        self.mesh.positions[self.index(face, vertex)]
    }
    fn normal(&self, face: usize, vertex: usize) -> [f32; 3] {
        self.mesh.normals[self.index(face, vertex)]
    }
    fn tex_coord(&self, face: usize, vertex: usize) -> [f32; 2] {
        self.mesh.uvs[self.index(face, vertex)]
    }
    fn set_tangent(&mut self, space: Option<TangentSpace>, face: usize, vertex: usize) {
        if let Some(space) = space {
            let mut tangent = space.tangent_encoded();
            // Raw glTF V increases down the image. Positive normal Y points up.
            tangent[3] = -tangent[3];
            self.tangents[face * 3 + vertex] = tangent;
        }
    }
}

pub(super) fn tangents(mesh: &StaticMesh, indices: &[u32]) -> Result<Vec<[f32; 4]>> {
    // MikkTSpace walks each welded vertex fan recursively. Bound even fans
    // welded from distinct indices, treating negative zero as the same position.
    let mut incidence = BTreeMap::new();
    for &index in indices {
        let key = mesh.positions[index as usize].map(|v| if v == 0.0 { 0 } else { v.to_bits() });
        let count = incidence.entry(key).or_insert(0usize);
        *count += 1;
        ensure!(
            *count <= MAX_COINCIDENT_CORNERS,
            "normal texture vertex fan exceeds corner limit"
        );
    }
    drop(incidence);
    let mut corners = Corners {
        mesh,
        indices,
        tangents: vec![[0.; 4]; indices.len()],
    };
    bevy_mikktspace::generate_tangents(&mut corners)
        .map_err(|error| anyhow::anyhow!("MikkTSpace tangent generation failed: {error:?}"))?;
    ensure!(
        corners.tangents.iter().all(|t| t[3].abs() == 1.
            && t[..3].iter().all(|v| v.is_finite())
            && (t[..3].iter().map(|v| v * v).sum::<f32>() - 1.).abs() < 1e-3),
        "normal texture requires a finite tangent frame at every corner"
    );
    Ok(corners.tangents)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn shared_indices_keep_opposite_tangent_signs_at_mirrored_corners() {
        let mesh = StaticMesh {
            name: "mirrored fan".into(),
            positions: vec![[0., 0., 0.], [1., 0., 0.], [0., 1., 0.], [-1., 0., 0.]],
            normals: vec![[0., 0., 1.]; 4],
            uvs: vec![[0., 0.], [1., 0.], [0., 1.], [1., 0.]],
            primitives: Vec::new(),
        };
        let tangents = tangents(&mesh, &[0, 1, 2, 0, 2, 3]).unwrap();
        assert_eq!(tangents[0], [1., 0., 0., -1.]);
        assert_eq!(tangents[3], [-1., 0., 0., 1.]);
    }

    #[test]
    fn gltf_positive_green_tilts_toward_decreasing_v() {
        use glam::{Vec3, Vec4};

        let mesh = StaticMesh {
            name: "top-left texture origin".into(),
            positions: vec![[0., 0., 0.], [1., 0., 0.], [0., 1., 0.]],
            normals: vec![[0., 0., 1.]; 3],
            uvs: vec![[0., 1.], [1., 1.], [0., 0.]],
            primitives: Vec::new(),
        };
        let tangent = Vec4::from_array(tangents(&mesh, &[0, 1, 2]).unwrap()[0]);
        let bitangent = Vec3::Z.cross(tangent.truncate()) * tangent.w;
        let green = 2. * (204. / 255.) - 1.;
        let shaded = (Vec3::Z + green * bitangent).normalize();
        assert!(
            shaded.dot(Vec3::Y) > 0.,
            "positive green should tilt up: {shaded:?}"
        );
    }
}
