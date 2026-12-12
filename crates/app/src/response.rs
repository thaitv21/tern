//! Response viewer for HTTP/GraphQL tabs.

use crate::highlight::{Lang, pretty_json, pretty_xml};
use crate::tab::{ResponsePane, Tab};
use crate::widgets::*;
use egui::{Color32, RichText, Ui};
use postman_script::ConsoleLevel as LogLevel;

const MAX_RENDER: usize = 2 * 1024 * 1024;

pub fn show(ui: &mut Ui, tab: &mut Tab) -> bool {
    let mut cancel = false;
    if tab.running.is_some() {
        ui.add_space(40.0);
        ui.vertical_centered(|ui| {
            ui.spinner();
            ui.label("Sending request…");
            if ui.button("Cancel").clicked() {
                cancel = true;
            }
        });
        return cancel;
    }
    let Some(out) = &tab.last else {
        ui.add_space(40.0);
        ui.vertical_centered(|ui| {
            ui.weak("Enter the URL and click Send to get a response.");
            ui.weak("Ctrl/Cmd+Enter sends · Ctrl/Cmd+S saves · Ctrl/Cmd+T opens a new tab");
        });
        return false;
    };

    if let Some(err) = &out.script_error {
        ui.colored_label(Color32::from_rgb(230, 90, 90), format!("Script error: {err}"));
    }

    let resp = match &out.result {
        Err(e) => {
            ui.add_space(20.0);
            egui::Frame::group(ui.style()).show(ui, |ui| {
                ui.set_width(ui.available_width());
                ui.label(RichText::new(e.kind.label()).heading().color(Color32::from_rgb(230, 90, 90)));
                ui.label(&e.message);
                if let Some(r) = &out.resolved {
                    ui.add_space(6.0);
                    ui.weak(format!("{} {}", r.method, r.url));
                }
                ui.add_space(6.0);
                ui.weak(match e.kind {
                    postman_protocols::ErrorKind::Dns => "Check the host name and your network connection.",
                    postman_protocols::ErrorKind::Tls => {
                        "Certificate problem? You can disable SSL verification in Settings."
                    }
                    postman_protocols::ErrorKind::Timeout => {
                        "The server took too long. Increase the timeout in Settings."
                    }
                    postman_protocols::ErrorKind::Connect => "Is the server running and reachable on that port?",
                    _ => "",
                });
            });
            tests_and_console(ui, tab);
            return false;
        }
        Ok(r) => r,
    };

    // Status line
    ui.horizontal(|ui| {
        ui.label(
            RichText::new(format!("{} {}", resp.status, resp.status_text)).strong().color(status_color(resp.status)),
        );
        ui.separator();
        ui.label(human_duration(resp.elapsed));
        ui.separator();
        ui.label(human_size(resp.size));
        ui.separator();
        ui.weak(&resp.version);
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            if ui.small_button("Save…").on_hover_text("Save response body to a file").clicked() {
                if let Some(p) = rfd::FileDialog::new().set_file_name(suggest_name(resp)).save_file() {
                    let _ = std::fs::write(p, &resp.body);
                }
            }
            if ui.small_button("Copy").clicked() {
                ui.ctx().copy_text(resp.body_text());
            }
        });
    });

    let passed = out.tests.iter().filter(|t| t.passed).count();
    let tests_label = if out.tests.is_empty() {
        "Test Results".to_string()
    } else {
        format!("Test Results ({passed}/{})", out.tests.len())
    };
    pane_tabs(
        ui,
        &mut tab.ui.response_pane,
        &[
            (ResponsePane::Body, "Body".into()),
            (ResponsePane::Headers, count_label("Headers", resp.headers.len())),
            (ResponsePane::Cookies, count_label("Cookies", resp.cookies.len())),
            (ResponsePane::Tests, tests_label),
            (ResponsePane::Console, count_label("Console", out.console.len())),
        ],
    );
    ui.separator();

    match tab.ui.response_pane {
        ResponsePane::Body => {
            let is_json = resp.is_json();
            let ct = resp.content_type().to_lowercase();
            let is_xml = ct.contains("xml") || ct.contains("html");
            ui.horizontal(|ui| {
                ui.selectable_value(&mut tab.ui.raw_response, false, "Pretty");
                ui.selectable_value(&mut tab.ui.raw_response, true, "Raw");
                ui.weak(if is_json {
                    "JSON"
                } else if is_xml {
                    "XML/HTML"
                } else {
                    "Text"
                });
            });
            let gen_key = tab.generation * 2 + u64::from(tab.ui.raw_response);
            if tab.ui.pretty_cache.as_ref().map(|(g, _)| *g) != Some(gen_key) {
                let mut text = if resp.body.len() > MAX_RENDER {
                    let mut t = String::from_utf8_lossy(&resp.body[..MAX_RENDER]).into_owned();
                    t.push_str("\n\n… (truncated; use Save… to get the full body)");
                    t
                } else {
                    resp.body_text()
                };
                if !tab.ui.raw_response && resp.body.len() <= MAX_RENDER {
                    if is_json {
                        if let Some(p) = pretty_json(&text) {
                            text = p;
                        }
                    } else if is_xml {
                        text = pretty_xml(&text);
                    }
                }
                tab.ui.pretty_cache = Some((gen_key, text));
            }
            let text = &tab.ui.pretty_cache.as_ref().unwrap().1;
            let lang = if tab.ui.raw_response {
                Lang::Plain
            } else if is_json {
                Lang::Json
            } else if is_xml {
                Lang::Xml
            } else {
                Lang::Plain
            };
            egui::ScrollArea::both().id_salt("resp_body").auto_shrink([false, false]).show(ui, |ui| {
                code_view(ui, ("resp", tab.id), text, lang);
            });
        }
        ResponsePane::Headers => {
            egui::ScrollArea::vertical().id_salt("resp_headers").auto_shrink([false, false]).show(ui, |ui| {
                egui::Grid::new("resp_headers_grid").num_columns(2).striped(true).spacing([16.0, 4.0]).show(ui, |ui| {
                    for (k, v) in &resp.headers {
                        ui.label(RichText::new(k).strong());
                        ui.add(egui::Label::new(v).wrap().selectable(true));
                        ui.end_row();
                    }
                });
            });
        }
        ResponsePane::Cookies => {
            if resp.cookies.is_empty() {
                ui.weak("No cookies were set by this response.");
            }
            egui::Grid::new("resp_cookies").num_columns(6).striped(true).spacing([12.0, 4.0]).show(ui, |ui| {
                if !resp.cookies.is_empty() {
                    for h in ["Name", "Value", "Domain", "Path", "Expires", "Flags"] {
                        ui.strong(h);
                    }
                    ui.end_row();
                }
                for c in &resp.cookies {
                    ui.label(&c.name);
                    ui.add(egui::Label::new(&c.value).truncate().selectable(true));
                    ui.label(c.domain.clone().unwrap_or_default());
                    ui.label(c.path.clone().unwrap_or_default());
                    ui.label(c.expires.clone().unwrap_or_else(|| "Session".into()));
                    let mut flags = vec![];
                    if c.http_only {
                        flags.push("HttpOnly");
                    }
                    if c.secure {
                        flags.push("Secure");
                    }
                    ui.label(flags.join(", "));
                    ui.end_row();
                }
            });
        }
        ResponsePane::Tests | ResponsePane::Console => tests_and_console(ui, tab),
    }
    false
}

fn tests_and_console(ui: &mut Ui, tab: &Tab) {
    let Some(out) = &tab.last else { return };
    egui::ScrollArea::vertical().id_salt("tests_console").auto_shrink([false, false]).show(ui, |ui| {
        if tab.ui.response_pane == ResponsePane::Console || out.result.is_err() {
            if out.console.is_empty() && tab.ui.response_pane == ResponsePane::Console {
                ui.weak("No console output. Use console.log() in scripts.");
            }
            for c in &out.console {
                let (level, line) = (&c.level, &c.text);
                let color = match level {
                    LogLevel::Error => Color32::from_rgb(230, 90, 90),
                    LogLevel::Warn => Color32::from_rgb(230, 170, 60),
                    LogLevel::Info => Color32::from_rgb(100, 170, 240),
                    LogLevel::Log => ui.visuals().text_color(),
                };
                ui.label(RichText::new(line).monospace().color(color));
            }
        }
        if tab.ui.response_pane == ResponsePane::Tests || out.result.is_err() {
            if out.tests.is_empty() && tab.ui.response_pane == ResponsePane::Tests {
                ui.weak("No tests. Write tests in the Tests tab using pm.test().");
            }
            for t in &out.tests {
                ui.horizontal(|ui| {
                    if t.passed {
                        ui.label(
                            RichText::new(" PASS ")
                                .strong()
                                .background_color(Color32::from_rgb(40, 140, 80))
                                .color(Color32::WHITE),
                        );
                    } else {
                        ui.label(
                            RichText::new(" FAIL ")
                                .strong()
                                .background_color(Color32::from_rgb(180, 50, 50))
                                .color(Color32::WHITE),
                        );
                    }
                    ui.label(&t.name);
                    if let Some(e) = &t.error {
                        ui.weak(format!("| {e}"));
                    }
                });
            }
        }
    });
}

fn suggest_name(resp: &postman_protocols::HttpResponse) -> String {
    let ct = resp.content_type();
    let ext = if ct.contains("json") {
        "json"
    } else if ct.contains("html") {
        "html"
    } else if ct.contains("xml") {
        "xml"
    } else if ct.contains("png") {
        "png"
    } else if ct.contains("jpeg") {
        "jpg"
    } else if ct.contains("pdf") {
        "pdf"
    } else {
        "txt"
    };
    format!("response.{ext}")
}
