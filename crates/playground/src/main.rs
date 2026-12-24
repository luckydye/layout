//! Interactive constraint playground: `cargo run --release -p playground`

mod controls;
mod panels;
mod session;
mod stage;
mod text;
mod theme;

use eframe::egui::{self, CentralPanel, Event, Frame, Key, Modifiers};
use eframe::egui_wgpu::RenderState;
use layout_gpu::renderer::RenderPipelines;
use layout_gpu::solver::Pipelines;
use panels::{Overlay, TreeTab};
use session::{Command, Gpu, Session};
use stage::{Mode, Stage};
use std::sync::Arc;

pub struct Playground {
    pub render_state: RenderState,
    /// Created in the first frame, because fonts do not exist earlier.
    pub session: Option<Session>,
    pub stage: Stage,
    pub overlay: Overlay,
    /// Whether a field was being edited in the previous frame.
    pub was_editing: bool,
    /// The pointer press of the previous frame.
    pub last_press: Option<f64>,
}

pub fn shortcuts(ui: &egui::Ui, session: &Session, stage: &mut Stage, commands: &mut Vec<Command>) {
    if ui.ctx().egui_wants_keyboard_input() || stage.drag.is_some() {
        return;
    }
    let is_pressed = |modifiers, key| ui.input_mut(|input| input.consume_key(modifiers, key));
    if is_pressed(Modifiers::COMMAND | Modifiers::SHIFT, Key::Z) {
        commands.push(Command::Redo);
    }
    if is_pressed(Modifiers::COMMAND, Key::Z) {
        commands.push(Command::Undo);
    }
    if is_pressed(Modifiers::COMMAND, Key::D) {
        commands.push(Command::Duplicate);
    }
    // These arrive as events of their own instead of keys.
    let has_event = |is_wanted: fn(&Event) -> bool| ui.input(|input| input.events.iter().any(is_wanted));
    if has_event(|event| matches!(event, Event::Copy)) && !session.selection.is_empty() {
        commands.push(Command::Copy);
        // Pasting is only reported while the system clipboard has a text.
        let names: Vec<String> = session.selection.iter().map(|id| session.name(*id)).collect();
        ui.ctx().copy_text(names.join("\n"));
    }
    if has_event(|event| matches!(event, Event::Paste(_))) {
        commands.push(Command::Paste);
    }
    for (mode, key, _) in Mode::ALL {
        if is_pressed(Modifiers::NONE, key) && mode.is_available(session) {
            stage.mode = (stage.mode != Some(mode)).then_some(mode);
        }
    }
    if is_pressed(Modifiers::NONE, Key::A) {
        commands.push(Command::Add);
    }
    stage.needs_fit |= is_pressed(Modifiers::NONE, Key::Num0);
    stage.shows_constraints ^= is_pressed(Modifiers::NONE, Key::V);
    stage.shows_outliner ^= is_pressed(Modifiers::NONE, Key::E);
    if is_pressed(Modifiers::NONE, Key::Delete) || is_pressed(Modifiers::NONE, Key::Backspace) {
        commands.push(Command::Delete);
    }
    let selected = session.selected();
    if is_pressed(Modifiers::NONE, Key::Escape) && stage.mode.take().is_none() {
        let id = selected.and_then(|id| session.document.element(id).parent);
        commands.push(Command::Select { id, extend: false });
    }
    if is_pressed(Modifiers::NONE, Key::Enter) {
        if Mode::Text.is_available(session) {
            stage.mode = Some(Mode::Text);
        } else if let Some(first) = session.document.siblings(selected).first() {
            commands.push(Command::Select { id: Some(*first), extend: false });
        }
    }
    let Some(id) = selected else { return };
    for (key, step) in [(Key::ArrowLeft, -1), (Key::ArrowUp, -1), (Key::ArrowRight, 1), (Key::ArrowDown, 1)] {
        // Alt comes first, because the plain pattern also matches while Alt is held.
        if is_pressed(Modifiers::ALT, key) {
            commands.extend(session.slot_after_step(id, step).map(|slot| Command::MoveTo(id, slot)));
        } else if is_pressed(Modifiers::NONE, key) {
            commands.extend(session.sibling(id, step).map(|id| Command::Select { id: Some(id), extend: false }));
        }
    }
}

impl eframe::App for Playground {
    fn ui(&mut self, ui: &mut egui::Ui, _: &mut eframe::Frame) {
        let ctx = ui.ctx().clone();
        let session = self.session.get_or_insert_with(|| {
            let device = self.render_state.device.clone();
            let gpu = Gpu {
                solver: Pipelines::new(&device),
                render: Arc::new(RenderPipelines::new(&device, self.render_state.target_format)),
                queue: self.render_state.queue.clone(),
                device,
            };
            Session::new(&ctx, gpu, 1.0)
        });
        session.receive(self.stage.held());
        let mut commands = vec![];
        // Escape has already left the field by now, and should do nothing else.
        if !self.was_editing || self.stage.mode == Some(Mode::Text) {
            shortcuts(ui, session, &mut self.stage, &mut commands);
        }
        CentralPanel::default().frame(Frame::new()).show(ui, |ui| {
            let area = ui.available_rect_before_wrap();
            self.stage.show(ui, session, &mut commands);
            self.overlay.show(ui, area, session, &mut self.stage, &mut commands);
        });

        self.was_editing = ctx.egui_wants_keyboard_input();
        let has_commands = !commands.is_empty();
        // Letting go still belongs to the press, so dragging and dropping are undone together.
        let current_press = ctx.input(|input| input.pointer.press_start_time());
        let press = current_press.or(std::mem::replace(&mut self.last_press, current_press));
        // Fit once the new scene has been solved.
        self.stage.needs_fit |= commands.iter().any(|command| matches!(command, Command::LoadScene(_)));
        session.update(&ctx, commands, press, self.stage.glyph_scale());
        let is_settling = current_press.is_none() && session.parts.is_warm();
        if has_commands || session.solving.is_some() || session.needs_solve || session.is_moving || is_settling || self.stage.needs_fit {
            ctx.request_repaint();
        }
    }
}

fn main() -> eframe::Result {
    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default().with_inner_size([1440.0, 900.0]).with_min_inner_size([960.0, 600.0]),
        renderer: eframe::Renderer::Wgpu,
        ..Default::default()
    };
    eframe::run_native(
        "Material Layout",
        options,
        Box::new(|creation| {
            theme::apply(&creation.egui_ctx);
            let render_state = creation.wgpu_render_state.clone().expect("the wgpu renderer is active");
            Ok(Box::new(Playground { render_state, session: None, stage: Stage::new(), overlay: Overlay { tab: TreeTab::Elements, renaming: None, naming: None, placed: None }, was_editing: false, last_press: None }))
        }),
    )
}
