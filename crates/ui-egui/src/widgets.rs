//! Ribbon widgets: the font box and the command hint.

pub(crate) mod font_box;
mod hint;

pub(crate) use font_box::{font_box, font_picker};
pub(crate) use hint::command_hint;

#[cfg(test)]
mod tests;

/// Raw egui bodies have side effects and widget IDs that the framework's sizing passes cannot replay.
pub(crate) fn legacy_body(ui: &mut egui::Ui, salt: &str, body: impl FnOnce(&mut egui::Ui)) {
    let id = ui.make_persistent_id(salt);
    let previous = ui.data(|d| d.get_temp::<egui::Vec2>(id));
    if craft::ui::runtime::measure::active(ui.ctx()) || ui.is_sizing_pass() {
        ui.allocate_space(previous.unwrap_or(egui::vec2(ui.available_width(), 0.0)));
        return;
    }
    let shown = ui.push_id(salt, body);
    let size = shown.response.rect.size();
    if previous != Some(size) {
        ui.data_mut(|d| d.insert_temp(id, size));
        ui.ctx().request_repaint();
    }
}
