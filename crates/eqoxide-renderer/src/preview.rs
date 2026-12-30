//! The preview of one character with no world around the character.

use crate::models::HeadPart;
use crate::renderer::EqRenderer;
use crate::scene::SceneState;

/// The vertical field of view in degrees.
const FOV: f32 = 60.0;
const NEAR: f32 = 0.5;
const FAR: f32 = 5000.0;

/// The height of a character before the model loads.
const UNKNOWN_HEIGHT: f32 = 6.0;

/// Removes the animation state of the player from `states` if `model` differs from `last`, and
/// stores `model` in `last`.
///
/// The clip index in the state belongs to the clips of one model.
fn restart_on_new_model<S>(
    states: &mut std::collections::HashMap<u32, S>,
    last: &mut Option<(&'static str, u8)>,
    model: (&'static str, u8),
) {
    if last.replace(model) != Some(model) {
        states.remove(&0);
    }
}

/// Returns the eye and target of a camera that frames a character of `height` at the origin.
///
/// `screen_x` in -1..1 is where the character stands across a screen of `aspect`. `close_up`
/// frames the head instead of the whole body.
pub fn camera(height: f32, close_up: bool, screen_x: f32, aspect: f32) -> ([f32; 3], [f32; 3]) {
    // the middle of the view and the height of the view, in units of the character height
    let (middle, span) = if close_up { (0.9, 0.3) } else { (0.5, 1.35) };
    let half_tan = (FOV.to_radians() * 0.5).tan();
    let distance = height * span * 0.5 / half_tan;
    // the display camera draws +X to the right
    let x = -screen_x * distance * half_tan * aspect;
    let z = height * middle;
    ([x, distance, z], [x, 0.0, z])
}

/// Returns the sorted face variants that `parts` contains.
fn face_variants_of(parts: &[Option<HeadPart>]) -> Vec<u8> {
    let mut faces: Vec<u8> = parts
        .iter()
        .filter_map(|part| match part {
            Some(HeadPart::Face(face)) | Some(HeadPart::Hair(Some(face))) => Some(*face),
            _ => None,
        })
        .collect();
    faces.sort_unstable();
    faces.dedup();
    faces
}

impl EqRenderer {
    /// Returns the face variants of the model of `race` and `gender`, empty before the model
    /// loads.
    pub fn face_variants(&self, race: &str, gender: u8) -> Vec<u8> {
        match self.character_model_for(race, gender) {
            Some(crate::gpu::GpuModel::Skinned(model)) => face_variants_of(&model.head_parts),
            Some(crate::gpu::GpuModel::Static(model)) => face_variants_of(&model.head_parts),
            None => Vec::new(),
        }
    }

    /// Returns the height that the player pass gives the character of `scene`.
    fn preview_height(&self, scene: &SceneState) -> f32 {
        let archetype = crate::models::race_to_archetype(&scene.player_race);
        match self.character_model_for(&scene.player_race, scene.player_gender) {
            Some(crate::gpu::GpuModel::Skinned(model)) => {
                crate::models::skinned_target_height(&scene.player_race, archetype, model.true_height)
            }
            _ => UNKNOWN_HEIGHT,
        }
    }

    /// Draws the player of `scene` alone over the color `clear`.
    ///
    /// `scene` places the player at the origin. `close_up` and `screen_x` place the camera, as
    /// [`camera`] describes.
    #[allow(clippy::too_many_arguments)]
    pub fn render_preview(
        &mut self,
        encoder: &mut wgpu::CommandEncoder,
        view: &wgpu::TextureView,
        scene: &SceneState,
        close_up: bool,
        screen_x: f32,
        clear: wgpu::Color,
        dt: f32,
    ) {
        let model = crate::models::character_model_key(&scene.player_race, scene.player_gender);
        restart_on_new_model(&mut self.anim_states, &mut self.preview_model, model);
        self.prepare_characters(scene, scene.player_pos, dt);
        let aspect = self.surface_config.width as f32 / self.surface_config.height as f32;
        let (eye, target) = camera(self.preview_height(scene), close_up, screen_x, aspect);
        let view_proj =
            crate::camera::look_at_perspective(eye, target, [0.0, 0.0, 1.0], FOV, aspect, NEAR, FAR);
        let camera_data = crate::gpu::CameraUniformData {
            view_proj,
            camera_pos: [eye[0], eye[1], eye[2], 0.0],
            fog_color: [0.0; 4],
            fog_params: [0.0; 4],
        };
        self.queue.write_buffer(&self.camera_uniform.buf, 0, bytemuck::bytes_of(&camera_data));
        self.ensure_equipment_textures(scene);
        self.ensure_held_items(scene);

        encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
            label: Some("preview_clear"),
            color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                view,
                resolve_target: None,
                ops: wgpu::Operations { load: wgpu::LoadOp::Clear(clear), store: wgpu::StoreOp::Store },
            })],
            depth_stencil_attachment: Some(wgpu::RenderPassDepthStencilAttachment {
                view: &self.depth_view,
                depth_ops: Some(wgpu::Operations { load: wgpu::LoadOp::Clear(1.0), store: wgpu::StoreOp::Store }),
                stencil_ops: None,
            }),
            timestamp_writes: None,
            occlusion_query_set: None,
        });
        crate::pass::encode_player_pass(self, encoder, view, scene);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::camera::{look_at_perspective, project_to_screen};
    use crate::models::HeadPart;

    const W: u32 = 800;
    const H: u32 = 600;

    fn screen(point: [f32; 3], height: f32, close_up: bool, screen_x: f32) -> Option<[f32; 2]> {
        let aspect = W as f32 / H as f32;
        let (eye, target) = camera(height, close_up, screen_x, aspect);
        let view_proj = look_at_perspective(eye, target, [0.0, 0.0, 1.0], FOV, aspect, NEAR, FAR);
        project_to_screen(point, view_proj, W, H)
    }

    #[test]
    fn camera_puts_the_character_at_screen_x() {
        for (height, screen_x) in [(6.0, 0.0), (6.0, 0.5), (3.0, -0.4), (12.0, 0.5)] {
            let expected = (screen_x + 1.0) * 0.5 * W as f32;
            for z in [0.0, height] {
                let [x, y] = screen([0.0, 0.0, z], height, false, screen_x).unwrap();
                assert!((x - expected).abs() < 1.0, "{height} {screen_x}: x is {x}");
                assert!(y > 0.0 && y < H as f32, "{height}: z {z} is at y {y}");
            }
            let feet = screen([0.0, 0.0, 0.0], height, false, screen_x).unwrap();
            let head = screen([0.0, 0.0, height], height, false, screen_x).unwrap();
            assert!(feet[1] - head[1] > 0.6 * H as f32, "the character fills the screen");
        }
    }

    #[test]
    fn the_camera_faces_a_character_with_no_heading() {
        let (eye, target) = camera(6.0, false, 0.0, 1.0);
        // a model with a heading of zero faces +Y
        assert!(eye[1] > target[1] && eye[0] == target[0]);
    }

    #[test]
    fn close_up_frames_the_head() {
        let height = 6.0;
        let crown = screen([0.0, 0.0, height], height, true, 0.5).unwrap();
        let chin = screen([0.0, 0.0, height * 0.82], height, true, 0.5).unwrap();
        assert!(crown[1] > 0.0 && chin[1] < H as f32, "{crown:?} {chin:?}");
        assert!(chin[1] - crown[1] > 0.4 * H as f32, "the head fills the screen");
        assert!(screen([0.0, 0.0, 0.0], height, true, 0.5).is_none_or(|feet| feet[1] > H as f32));
    }

    #[test]
    fn a_new_model_restarts_the_preview_animation() {
        let mut states = std::collections::HashMap::from([(0, 7), (4, 9)]);
        let mut model = None;
        restart_on_new_model(&mut states, &mut model, ("HUM", 0));
        states.insert(0, 7);
        restart_on_new_model(&mut states, &mut model, ("HUM", 0));
        assert_eq!(states.get(&0), Some(&7));
        restart_on_new_model(&mut states, &mut model, ("DWF", 0));
        assert_eq!(states.get(&0), None);
        assert_eq!(states.get(&4), Some(&9));
    }

    #[test]
    fn face_variants_of_head_parts() {
        let parts = [
            None,
            Some(HeadPart::Face(3)),
            Some(HeadPart::Hair(Some(0))),
            Some(HeadPart::Hair(None)),
            Some(HeadPart::Face(0)),
        ];
        assert_eq!(face_variants_of(&parts), vec![0, 3]);
        assert!(face_variants_of(&[None]).is_empty());
    }
}
