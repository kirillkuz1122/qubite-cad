//! Native wgpu canvas. Owns the egui texture ID and caps the queue at one
//! CAD frame; the legacy synchronous renderer stays available for fallback.
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use eframe::{egui, egui_wgpu::RenderState};

use crate::error::CadError;
use crate::viewport::{Camera, MeshData, OffscreenRenderer};

const INTERACTIVE_PERIOD: Duration = Duration::from_nanos(33_333_334);
const POLL_DELAY: Duration = Duration::from_millis(12);

pub(super) enum Present {
    Submitted(Duration),
    Wait(Duration),
}

/// Sole owner of an egui native texture registration.
pub(super) struct DirectViewport {
    state: RenderState,
    target: Option<OffscreenRenderer>,
    texture_id: Option<egui::TextureId>,
    last_submit: Option<Instant>,
    pending: Option<Arc<AtomicBool>>,
}

impl DirectViewport {
    pub(super) fn new(state: RenderState) -> Self {
        Self {
            state,
            target: None,
            texture_id: None,
            last_submit: None,
            pending: None,
        }
    }

    pub(super) fn id(&self) -> Option<egui::TextureId> {
        self.texture_id
    }

    pub(super) fn adapter_info(&self) -> Option<&str> {
        Some(self.target.as_ref()?.adapter_info())
    }

    pub(super) fn present(
        &mut self,
        mesh: &MeshData,
        camera: &Camera,
        size: (u32, u32),
    ) -> Result<Present, CadError> {
        let start = Instant::now();
        if let Some(last) = self.last_submit {
            let remaining =
                INTERACTIVE_PERIOD.saturating_sub(start.saturating_duration_since(last));
            if !remaining.is_zero() {
                return Ok(Present::Wait(remaining));
            }
        }

        // Do not fill the queue while dragging on software GPUs. Poll is
        // non-blocking; the caller will repaint only if it still has work.
        if let Some(pending) = &self.pending {
            if !pending.load(Ordering::Acquire) {
                self.state
                    .device
                    .poll(wgpu::PollType::Poll)
                    .map_err(|error| CadError::Viewport(format!("wgpu poll: {error}")))?;
                if !pending.load(Ordering::Acquire) {
                    return Ok(Present::Wait(POLL_DELAY));
                }
            }
            self.pending = None;
        }

        if let Some(target) = self.target.as_ref().filter(|target| target.size() == size) {
            target.submit_shared(mesh, camera)?;
        } else {
            // Keep the previous registration until the new target submits
            // successfully. Screen resize never creates a new wgpu device.
            // Validate new attachments and texture binding on this driver.
            // Only initial allocation and resize enter this scope.
            let scope = self
                .state
                .device
                .push_error_scope(wgpu::ErrorFilter::Validation);
            let target = OffscreenRenderer::new_shared(size.0, size.1, &self.state)?;
            target.submit_shared(mesh, camera)?;
            let view = target.presentation_view().ok_or_else(|| {
                CadError::Viewport("вьюпорт не создал текстуру для egui".to_string())
            })?;
            let mut painter = self.state.renderer.write();
            if let Some(id) = self.texture_id {
                painter.update_egui_texture_from_wgpu_texture(
                    &self.state.device,
                    view,
                    wgpu::FilterMode::Linear,
                    id,
                );
            } else {
                self.texture_id = Some(painter.register_native_texture(
                    &self.state.device,
                    view,
                    wgpu::FilterMode::Linear,
                ));
            }
            drop(painter);
            if let Some(error) = pollster::block_on(scope.pop()) {
                return Err(CadError::Viewport(format!("wgpu direct target: {error}")));
            }
            self.target = Some(target);
        }

        let completed = Arc::new(AtomicBool::new(false));
        let flag = Arc::clone(&completed);
        self.state
            .queue
            .on_submitted_work_done(move || flag.store(true, Ordering::Release));
        self.pending = Some(completed);
        self.last_submit = Some(start);
        Ok(Present::Submitted(start.elapsed()))
    }
}

impl Drop for DirectViewport {
    fn drop(&mut self) {
        if let Some(id) = self.texture_id {
            self.state.renderer.write().free_texture(&id);
        }
    }
}

#[cfg(test)]
#[path = "direct_viewport_test.rs"]
mod tests;
