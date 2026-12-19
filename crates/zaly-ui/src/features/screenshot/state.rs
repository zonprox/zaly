//! Pure state machine for the fullscreen screenshot editor: selection handles, 1px arrow-key
//! nudging, zoomable magnifier loupe, 12 annotation tools, multi-step Undo/Redo, and OCR box.

use std::sync::Arc;

use gpui::RenderImage;
use zalo_domain::model::{
    AnnotationColor, AnnotationItem, AnnotationTool, CapturedMonitor, CropRect,
};

/// Active selection mouse-drag operation.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) enum SelectionDragMode {
    None,
    /// Drawing a brand-new selection rectangle from anchor `(x, y)`.
    Creating(f32, f32),
    /// Moving the entire existing selection rectangle; stores last image-pixel pointer position.
    Moving(f32, f32),
    /// Resizing one of the 8 selection handles (`0=NW, 1=N, 2=NE, 3=E, 4=SE, 5=S, 6=SW, 7=W`).
    ResizeHandle(u8),
    /// Drawing an annotation tool.
    DrawingAnnotation,
    /// Dragging an existing annotation in Select mode.
    DraggingAnnotation(usize, f32, f32),
    /// Dragging a Callout's tail pointer tip.
    DraggingCalloutTail(usize),
}

pub(super) struct EditorState {
    pub monitor: Arc<CapturedMonitor>,
    pub bg_image: Option<Arc<RenderImage>>,
    pub hide_was_active: bool,
    pub crop: Option<CropRect>,
    pub drag_mode: SelectionDragMode,
    pub tool: AnnotationTool,
    pub color: AnnotationColor,
    pub stroke_width: f32,
    pub step_counter: u32,
    pub annotations: Vec<AnnotationItem>,
    pub undo_stack: Vec<Vec<AnnotationItem>>,
    pub redo_stack: Vec<Vec<AnnotationItem>>,
    pub active_draft: Option<AnnotationItem>,
    pub selected_ann_idx: Option<usize>,
    pub cursor_img_px: Option<(f32, f32)>,
    pub loupe_zoom: u8,
    /// Pending inline text / callout edit anchor in image-pixel coordinates.
    pub text_edit_anchor: Option<(f32, f32)>,
    pub text_edit_is_callout: bool,
    /// In-editor OCR result box state.
    pub ocr_open: bool,
    pub ocr_busy: bool,
    pub ocr_text: String,
    pub ocr_engine: String,
    pub ocr_error: String,
}

impl EditorState {
    pub fn new(
        monitor: Arc<CapturedMonitor>,
        bg_image: Option<Arc<RenderImage>>,
        hide_was_active: bool,
    ) -> Self {
        Self {
            monitor,
            bg_image,
            hide_was_active,
            crop: None,
            drag_mode: SelectionDragMode::None,
            tool: AnnotationTool::Select,
            color: AnnotationColor::RED,
            stroke_width: 4.0,
            step_counter: 1,
            annotations: Vec::new(),
            undo_stack: Vec::new(),
            redo_stack: Vec::new(),
            active_draft: None,
            selected_ann_idx: None,
            cursor_img_px: None,
            loupe_zoom: 6,
            text_edit_anchor: None,
            text_edit_is_callout: false,
            ocr_open: false,
            ocr_busy: false,
            ocr_text: String::new(),
            ocr_engine: String::new(),
            ocr_error: String::new(),
        }
    }

    pub fn effective_crop(&self) -> CropRect {
        self.crop.filter(|c| c.is_valid()).unwrap_or(CropRect {
            x: 0,
            y: 0,
            width: self.monitor.width_px,
            height: self.monitor.height_px,
        })
    }

    pub fn push_undo_snapshot(&mut self) {
        if self.undo_stack.len() >= 64 {
            self.undo_stack.remove(0);
        }
        self.undo_stack.push(self.annotations.clone());
        self.redo_stack.clear();
    }

    pub fn undo(&mut self) -> bool {
        let Some(prev) = self.undo_stack.pop() else {
            return false;
        };
        self.redo_stack
            .push(std::mem::replace(&mut self.annotations, prev));
        self.selected_ann_idx = None;
        self.recompute_step_counter();
        true
    }

    pub fn redo(&mut self) -> bool {
        let Some(next) = self.redo_stack.pop() else {
            return false;
        };
        self.undo_stack
            .push(std::mem::replace(&mut self.annotations, next));
        self.selected_ann_idx = None;
        self.recompute_step_counter();
        true
    }

    pub fn recompute_step_counter(&mut self) {
        let max_step = self
            .annotations
            .iter()
            .filter_map(|a| match a {
                AnnotationItem::StepNumber { number, .. } => Some(*number),
                _ => None,
            })
            .max()
            .unwrap_or(0);
        self.step_counter = max_step.saturating_add(1);
    }

    /// Nudge either the active selected annotation or the crop selection rectangle by `(dx, dy)`
    /// exact physical pixels (bound to arrow keys / `Shift+Arrow`).
    pub fn nudge_px(&mut self, dx: i32, dy: i32) {
        if let Some(idx) = self.selected_ann_idx
            && let Some(ann) = self.annotations.get_mut(idx)
        {
            ann.translate(dx as f32, dy as f32);
            return;
        }
        if let Some(ref mut crop) = self.crop {
            let max_x = self.monitor.width_px.saturating_sub(crop.width);
            let max_y = self.monitor.height_px.saturating_sub(crop.height);
            crop.x = (crop.x as i64 + dx as i64).clamp(0, max_x as i64) as u32;
            crop.y = (crop.y as i64 + dy as i64).clamp(0, max_y as i64) as u32;
        }
    }

    /// Compute the 8 handle center coordinates in image-pixel space for `crop`.
    pub fn resize_handle_centers(crop: CropRect) -> [(f32, f32); 8] {
        let x0 = crop.x as f32;
        let y0 = crop.y as f32;
        let x1 = crop.right() as f32;
        let y1 = crop.bottom() as f32;
        let mx = (x0 + x1) * 0.5;
        let my = (y0 + y1) * 0.5;
        [
            (x0, y0), // 0: NW
            (mx, y0), // 1: N
            (x1, y0), // 2: NE
            (x1, my), // 3: E
            (x1, y1), // 4: SE
            (mx, y1), // 5: S
            (x0, y1), // 6: SW
            (x0, my), // 7: W
        ]
    }

    pub fn hit_test_resize_handle(&self, img_x: f32, img_y: f32, tol_px: f32) -> Option<u8> {
        let crop = self.crop.filter(|c| c.is_valid())?;
        for (idx, (hx, hy)) in Self::resize_handle_centers(crop).into_iter().enumerate() {
            if (img_x - hx).hypot(img_y - hy) <= tol_px {
                return Some(idx as u8);
            }
        }
        None
    }

    pub fn apply_resize_handle(&mut self, handle: u8, img_x: f32, img_y: f32) {
        let Some(crop) = self.crop else {
            return;
        };
        let mut x0 = crop.x as f32;
        let mut y0 = crop.y as f32;
        let mut x1 = crop.right() as f32;
        let mut y1 = crop.bottom() as f32;
        let mw = self.monitor.width_px as f32;
        let mh = self.monitor.height_px as f32;
        let cx = img_x.clamp(0.0, mw);
        let cy = img_y.clamp(0.0, mh);
        match handle {
            0 => {
                x0 = cx;
                y0 = cy;
            }
            1 => y0 = cy,
            2 => {
                x1 = cx;
                y0 = cy;
            }
            3 => x1 = cx,
            4 => {
                x1 = cx;
                y1 = cy;
            }
            5 => y1 = cy,
            6 => {
                x0 = cx;
                y1 = cy;
            }
            7 => x0 = cx,
            _ => {}
        }
        self.crop = Some(CropRect::from_points(
            x0,
            y0,
            x1,
            y1,
            self.monitor.width_px,
            self.monitor.height_px,
        ));
    }

    pub fn sample_pixel_rgb(&self, ix: u32, iy: u32) -> (u8, u8, u8) {
        let x = ix.min(self.monitor.width_px.saturating_sub(1));
        let y = iy.min(self.monitor.height_px.saturating_sub(1));
        let off = ((y as usize) * (self.monitor.width_px as usize) + (x as usize)) * 4;
        if off + 3 <= self.monitor.rgba.len() {
            (
                self.monitor.rgba[off],
                self.monitor.rgba[off + 1],
                self.monitor.rgba[off + 2],
            )
        } else {
            (0, 0, 0)
        }
    }

    pub fn point_in_crop(&self, ix: f32, iy: f32) -> bool {
        let Some(crop) = self.crop.filter(|c| c.is_valid()) else {
            return false;
        };
        ix >= crop.x as f32
            && ix <= crop.right() as f32
            && iy >= crop.y as f32
            && iy <= crop.bottom() as f32
    }

    pub fn select_all(&mut self) {
        self.crop = Some(CropRect {
            x: 0,
            y: 0,
            width: self.monitor.width_px,
            height: self.monitor.height_px,
        });
    }
}
