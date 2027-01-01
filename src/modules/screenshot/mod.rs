use std::{cell::RefCell, rc::Rc, sync::mpsc};

use gtk4::prelude::*;

mod canvas;
mod events;
mod render;
pub mod state;
mod toolbar;
mod ui;

use self::state::ScreenshotState;
use self::ui::ScreenshotWidgets;
use crate::action::{AppAction, GlobalAction, ScreenshotAction};
use crate::capture::clipboard;
use crate::common::cursor;
use crate::modules::screenshot::canvas::Canvas;

pub fn run(app: &gtk4::Application) {
    let (tx, rx) = mpsc::channel::<AppAction>();
    let app_handle = app.clone();
    let mut state = ScreenshotState::default();

    let canvas = Rc::new(Canvas::from_screenshot().expect("Failed to create "));

    let screen_size = canvas.get_screen_size();
    state.set_screen_size(screen_size);

    let state = Rc::new(RefCell::new(state));

    let widgets = Rc::new(ScreenshotWidgets::build(
        app,
        tx.clone(),
        state.clone(),
        canvas.clone(),
    ));

    crate::modules::screenshot::events::init_events(tx, &widgets);

    glib::idle_add_local(move || {
        while let Ok(action) = rx.try_recv() {
            handle_action(&app_handle, action, &state, &widgets, &canvas);
        }
        glib::ControlFlow::Continue
    });
}

fn needs_canvas_redraw(action: &ScreenshotAction) -> bool {
    // MouseMove only updates the cursor and toolbar; DragUpdate changes the canvas preview.
    !matches!(action, ScreenshotAction::MouseMove(..))
}

fn handle_action(
    app: &gtk4::Application,
    action: AppAction,
    state: &Rc<RefCell<ScreenshotState>>,
    widgets: &ScreenshotWidgets,
    canvas: &Canvas,
) {
    let mut s = state.borrow_mut();
    let mut need_redraw = false;

    match action {
        AppAction::Global(GlobalAction::Quit) => {
            s.cancel_text();
            app.quit();
        }
        AppAction::Screenshot(sub_action) => {
            need_redraw = needs_canvas_redraw(&sub_action);
            match sub_action {
                ScreenshotAction::SetTool(tool) => {
                    if let Some(shape) = s.set_tool(tool) {
                        canvas.apply_shape(&shape, s.selection().rect());
                    }
                }
                ScreenshotAction::SetColor(red, green, blue) => s.set_color((red, green, blue)),
                ScreenshotAction::ToggleMode => {
                    if s.selection().is_active() && !s.is_paused() {
                        s.toggle_pause();
                        widgets.toolbar.widget().set_opacity(1.0);
                        widgets.toolbar.widget().set_can_target(true);
                    }
                }
                ScreenshotAction::MouseMove(x, y) => {
                    s.set_mouse_pos((x, y));
                    if s.selection().is_active() {
                        cursor::update_cursor(
                            s.selection().rect(),
                            s.mouse_pos(),
                            &widgets.drawing_area,
                        );
                        if s.is_paused() {
                            widgets
                                .toolbar
                                .update_position(s.selection().rect(), s.screen_size());
                        }
                    }
                }
                ScreenshotAction::DragBegin(x, y) => {
                    if let Some(shape) = s.commit_text() {
                        canvas.apply_shape(&shape, s.selection().rect());
                    }
                    s.begin_drag(x, y);
                }
                ScreenshotAction::DragUpdate(x, y) => {
                    s.update_drag(x, y);
                    widgets
                        .toolbar
                        .update_position(s.selection().rect(), s.screen_size());
                }
                ScreenshotAction::DragEnd => {
                    if let Some(shape) = s.current_shape() {
                        canvas.apply_shape(shape, s.selection().rect());
                    }
                    s.end_drag();

                    if !s.is_paused() {
                        let buf = s
                            .export_selection(&canvas.surface.borrow())
                            .expect("Failed export");
                        let _ = clipboard::copy_to_clipboard(&buf);

                        app.quit();
                    }
                }
                ScreenshotAction::TextInput(ch) => s.append_text(ch),
                ScreenshotAction::TextBackspace => s.backspace_text(),
                ScreenshotAction::TextCommit => {
                    if let Some(shape) = s.commit_text() {
                        canvas.apply_shape(&shape, s.selection().rect());
                    }
                }
                ScreenshotAction::Save => {
                    if let Some(shape) = s.commit_text() {
                        canvas.apply_shape(&shape, s.selection().rect());
                    }

                    let buf = s
                        .export_selection(&canvas.surface.borrow())
                        .expect("Failed export");
                    let _ = clipboard::copy_to_clipboard(&buf);
                    app.quit();
                }

                ScreenshotAction::Undo => canvas.restore_snapshot(),
            }
        }
    }

    if need_redraw {
        widgets.drawing_area.queue_draw();
    }
}

#[cfg(test)]
mod tests {
    use super::state::{Rect, Tool};
    use super::*;

    #[test]
    fn passive_pointer_motion_does_not_invalidate_canvas_but_drag_and_edit_actions_do() {
        let hover_requests = (0..1000)
            .map(|x| ScreenshotAction::MouseMove(x, x))
            .filter(needs_canvas_redraw)
            .count();

        let actions = [
            ScreenshotAction::DragBegin(40, 40),
            ScreenshotAction::DragUpdate(30, 30),
            ScreenshotAction::DragEnd,
            ScreenshotAction::ToggleMode,
            ScreenshotAction::SetTool(Tool::Text),
            ScreenshotAction::TextInput('a'),
            ScreenshotAction::TextBackspace,
            ScreenshotAction::TextCommit,
            ScreenshotAction::SetColor(10, 20, 30),
            ScreenshotAction::Save,
            ScreenshotAction::Undo,
        ];
        for action in actions {
            assert!(needs_canvas_redraw(&action));
        }

        assert_eq!(
            hover_requests, 0,
            "redraw requests from 1000 passive motion events"
        );
    }

    fn preview_pixels(state: &ScreenshotState) -> Vec<u8> {
        let background = cairo::ImageSurface::create(cairo::Format::ARgb32, 200, 160).unwrap();
        let background_cr = cairo::Context::new(&background).unwrap();
        background_cr.set_source_rgb(1.0, 1.0, 1.0);
        background_cr.paint().unwrap();
        background_cr.set_source_rgb(0.0, 0.0, 0.0);
        for x in (0..200).step_by(20) {
            background_cr.rectangle(x as f64, 0.0, 10.0, 160.0);
        }
        background_cr.fill().unwrap();

        let surface = cairo::ImageSurface::create(cairo::Format::ARgb32, 200, 160).unwrap();
        let cr = cairo::Context::new(&surface).unwrap();
        cr.set_source_surface(&background, 0.0, 0.0).unwrap();
        cr.paint().unwrap();
        render::draw_selection(&cr, state.selection().rect(), (200.0, 160.0));
        if let Some(shape) = state.current_shape() {
            render::draw_shape_clipped(&background, &cr, shape, state.selection().rect());
        }
        let mut bytes = Vec::new();
        surface.write_to_png(&mut bytes).unwrap();
        bytes
    }

    #[test]
    fn motion_preserves_selection_and_annotation_preview_until_drag_updates() {
        let mut state = ScreenshotState::default();
        state.set_screen_size((200, 160));
        state.begin_drag(20, 20);
        state.update_drag(120, 100);
        state.toggle_pause();
        state.end_drag();
        let selection = Rect {
            x: 20,
            y: 20,
            w: 120,
            h: 100,
        };
        assert_eq!(*state.selection().rect(), selection);

        for tool in [Tool::Arrow, Tool::Rectangle, Tool::Blur] {
            state.set_tool(tool);
            state.begin_drag(50, 50);
            state.update_drag(30, 30);
            let shape = state.current_shape().unwrap().clone();
            let before = preview_pixels(&state);
            state.set_mouse_pos((100, 100));
            assert_eq!(state.mouse_pos(), (100, 100));
            assert_eq!(*state.selection().rect(), selection);
            assert_eq!(state.current_shape(), Some(&shape));
            assert_eq!(preview_pixels(&state), before);

            state.update_drag(60, 35);
            assert_ne!(state.current_shape(), Some(&shape));
            assert_ne!(preview_pixels(&state), before);
            state.end_drag();
        }
    }
}
