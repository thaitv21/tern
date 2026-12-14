//! GraphQL schema explorer and query builder.

use crate::editor::pane_header;
use crate::tab::GraphQlSchemaState;
use crate::theme::icon;
use crate::theme::{self, pal};
use egui::text::LayoutJob;
use egui::{Align, FontId, RichText, TextEdit, TextFormat, Ui};

/// Schema explorer and query builder (right side of the GraphQL editor).
///
/// STUB: currently a read-only explorer; the builder workstream adds field checkboxes that
/// edit `query` (and `variables` for required arguments).
pub fn explorer(
    ui: &mut Ui,
    schema: &GraphQlSchemaState,
    query: &mut String,
    variables: &mut String,
    filter: &mut String,
    show: &mut bool,
) {
    let _ = (&query, &variables);
    let p = pal(ui);
    ui.add_space(2.0);
    ui.horizontal(|ui| {
        pane_header(ui, "SCHEMA");
        ui.with_layout(egui::Layout::right_to_left(Align::Center), |ui| {
            if theme::icon_button(ui, icon::X, "Close schema").clicked() {
                *show = false;
            }
        });
    });
    match schema {
        GraphQlSchemaState::None => {}
        GraphQlSchemaState::Loading(_) => {
            ui.horizontal(|ui| {
                ui.spinner();
                ui.label(RichText::new("Fetching schema…").color(p.text_muted));
            });
        }
        GraphQlSchemaState::Failed(e) => {
            ui.label(RichText::new(e).color(p.danger));
        }
        GraphQlSchemaState::Loaded(s) => {
            ui.add_sized(
                [ui.available_width(), 28.0],
                TextEdit::singleline(filter)
                    .align(egui::Align2::LEFT_CENTER)
                    .hint_text("\u{E30C} Search types and fields"),
            );
            ui.add_space(4.0);
            let f = filter.to_lowercase();
            let mono = FontId::monospace(11.5);
            egui::ScrollArea::vertical().id_salt("schema_scroll").auto_shrink([false, false]).show(ui, |ui| {
                let roots = [s.query_type.as_deref(), s.mutation_type.as_deref(), s.subscription_type.as_deref()];
                let mut types: Vec<_> = s.user_types().collect();
                types.sort_by_key(|t| (!roots.contains(&Some(t.name.as_str())), t.name.clone()));
                for t in types {
                    let matches = f.is_empty()
                        || t.name.to_lowercase().contains(&f)
                        || t.fields.iter().any(|fl| fl.name.to_lowercase().contains(&f));
                    if !matches {
                        continue;
                    }
                    let mut title = LayoutJob::default();
                    title.append(
                        &t.name,
                        0.0,
                        TextFormat { font_id: FontId::proportional(13.0), color: p.text, ..Default::default() },
                    );
                    title.append(
                        &t.kind.to_lowercase(),
                        8.0,
                        TextFormat { font_id: FontId::proportional(11.0), color: p.text_faint, ..Default::default() },
                    );
                    egui::CollapsingHeader::new(title)
                        .id_salt(&t.name)
                        .default_open(roots.contains(&Some(t.name.as_str())))
                        .show(ui, |ui| {
                            ui.spacing_mut().item_spacing.y = 3.0;
                            if !t.description.is_empty() {
                                ui.label(RichText::new(&t.description).size(11.5).color(p.text_muted));
                            }
                            for fl in &t.fields {
                                let mut job = LayoutJob::default();
                                let fmt = |c| TextFormat { font_id: mono.clone(), color: c, ..Default::default() };
                                job.append(&fl.name, 0.0, fmt(p.text));
                                if !fl.args.is_empty() {
                                    let args = fl
                                        .args
                                        .iter()
                                        .map(|a| format!("{}: {}", a.name, a.type_name))
                                        .collect::<Vec<_>>()
                                        .join(", ");
                                    job.append(&format!("({args})"), 0.0, fmt(p.text_muted));
                                }
                                job.append(": ", 0.0, fmt(p.text_faint));
                                job.append(&fl.type_name, 0.0, fmt(p.info));
                                let resp = ui.add(egui::Label::new(job).wrap());
                                if !fl.description.is_empty() {
                                    resp.on_hover_text(&fl.description);
                                }
                            }
                            for v in &t.enum_values {
                                ui.label(RichText::new(v).font(mono.clone()).color(p.success));
                            }
                        });
                }
            });
        }
    }
}
