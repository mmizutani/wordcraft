//! Ribbon widgets: the font box and the command hint.

pub(crate) mod font_box;
mod hint;

pub(crate) use font_box::{font_box, font_picker};
pub(crate) use hint::command_hint;

#[cfg(test)]
mod tests;

/// Raw egui bodies run once; a framework container reports their last real size during layout.
pub(crate) fn legacy_body(ui: &mut egui::Ui, salt: &str, body: impl FnOnce(&mut egui::Ui)) {
    use craft::ui::contract::{Props as _, ShowContainer as _, Sizing};
    use craft::ui::layout_components::Row;
    let id = ui.make_persistent_id(salt);
    let previous = ui.data(|d| d.get_temp::<egui::Vec2>(id));
    let mut body = Some(body);
    Row::new().id_salt(salt).sizing(Sizing::FillWidth).least_height(previous.map_or(0.0, |size| size.y)).show(ui, |ui, _| {
        if craft::ui::runtime::measure::active(ui.ctx()) || ui.is_sizing_pass() {
            return;
        }
        let Some(body) = body.take() else { return };
        let size = ui.vertical(body).response.rect.size();
        if previous != Some(size) {
            ui.data_mut(|d| d.insert_temp(id, size));
            ui.ctx().request_repaint();
        }
    });
}
