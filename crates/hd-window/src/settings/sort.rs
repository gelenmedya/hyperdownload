use gpui::*;
use rf_ui::dialog::{Colors, Dialog, Form};
use rf_ui::input::{Input, InputState};
use rf_ui::scrollbar::ScrollbarMode;
use rf_ui::tokens::{icon, radius, space, typography as ty};
use rf_ui::{h_flex, v_flex, Icon, IconName as I};
use serde_json::{Value, json};

use crate::downloads::Downloads;
use crate::look::Palette;
use crate::model::folders::SortRules;
use crate::view::button;

struct RuleField {
    label: &'static str,
    name: Entity<InputState>,
    folder: Entity<InputState>,
    extensions: Entity<InputState>,
}

struct SortEditor {
    rules: Vec<RuleField>,
    owner: WeakEntity<Downloads>,
    palette: Palette,
}

fn parse_extensions(text: &str) -> std::result::Result<Vec<String>, &'static str> {
    let mut out = Vec::new();
    for token in text.split(|c: char| c == ',' || c.is_whitespace()) {
        let token = token.trim().trim_start_matches('.');
        if token.is_empty() { continue; }
        if !token.chars().all(|c| c.is_ascii_alphanumeric()) {
            return Err("File endings can only contain letters and digits, such as mp4 or pdf.");
        }
        out.push(token.to_ascii_lowercase());
    }
    Ok(out)
}

fn leaf_of(path: &str) -> String {
    let trimmed = path.trim_end_matches(['/', '\\']);
    trimmed.rsplit(['/', '\\']).next().filter(|s| !s.is_empty()).unwrap_or(trimmed).to_owned()
}

impl Focusable for SortEditor {
    fn focus_handle(&self, cx: &App) -> FocusHandle { self.rules[0].folder.focus_handle(cx) }
}

impl Form for SortEditor {
    fn field_row(&self, window: &Window, cx: &App) -> Option<usize> {
        self.rules.iter().position(|r| {
            r.name.focus_handle(cx).is_focused(window)
                || r.folder.focus_handle(cx).is_focused(window)
                || r.extensions.focus_handle(cx).is_focused(window)
        }).map(|i| i + 1)
    }

    fn body(&self, window: &Window, cx: &mut Context<Dialog<Self>>) -> (Div, Colors) {
        let p = self.palette;
        let caption = |text: &str| ty::CAPTION.apply(div()).text_color(p.secondary).child(text.to_owned());
        let mut body = v_flex().gap(space::SM)
            .child(ty::CAPTION.apply(div()).flex_none().text_color(p.secondary)
                .child("Choose a name and folder for each file type, and the endings that go in it (comma or space separated)."))
            .child(h_flex().flex_none().gap(space::SM)
                .child(div().w(rems(6.)).child(caption("File type")))
                .child(div().flex_1().min_w_0().child(caption("Name")))
                .child(div().flex_1().min_w_0().child(caption("Folder")))
                .child(div().flex_1().min_w_0().child(caption("File endings"))));
        for (i, rule) in self.rules.iter().enumerate() {
            let name_focused = rule.name.focus_handle(cx).is_focused(window);
            let folder_focused = rule.folder.focus_handle(cx).is_focused(window);
            let ext_focused = rule.extensions.focus_handle(cx).is_focused(window);
            let folder_entity = rule.folder.clone();
            let name_entity = rule.name.clone();
            let label = rule.label;
            let pick = button(("pick-folder", i), format!("Choose {label} folder"), p)
                .size(rems(2.)).flex_shrink_0()
                .child(Icon::new(I::FolderOpen).size(icon::MD).text_color(p.secondary))
                .on_click(cx.listener(move |_, _, window, cx| {
                    let result = cx.prompt_for_paths(PathPromptOptions {
                        files: false, directories: true, multiple: false,
                        prompt: Some(format!("Choose {label} folder").into()),
                    });
                    let folder_entity = folder_entity.downgrade();
                    let name_entity = name_entity.downgrade();
                    cx.spawn_in(window, async move |_, cx| {
                        let result = result.await;
                        if let Ok(Ok(Some(paths))) = result {
                            if let Some(path) = paths.first() {
                                let _ = folder_entity.update_in(cx, |input, window, cx| {
                                    input.set_value(path.to_string_lossy().into_owned(), window, cx);
                                });
                                let _ = name_entity.update_in(cx, |input, window, cx| {
                                    if let Some(leaf) = path.file_name() {
                                        input.set_value(leaf.to_string_lossy().into_owned(), window, cx);
                                    }
                                });
                            }
                        }
                    }).detach();
                }));
            body = body.child(h_flex().flex_none().gap(space::SM)
                .child(div().w(rems(6.)).child(ty::LABEL.apply(div()).child(label)))
                .child(div().flex_1().min_w_0().child(Input::new(&rule.name, |_, _, _, _| {}).appearance(false)
                    .rounded(radius::SMALL).bg(p.content).h(rems(2.)).border(px(2.))
                    .border_color(if name_focused { p.accent } else { p.border })))
                .child(h_flex().flex_1().min_w_0().gap(space::XS)
                    .child(div().flex_1().min_w_0().child(Input::new(&rule.folder, |_, _, _, _| {}).appearance(false)
                        .rounded(radius::SMALL).bg(p.content).h(rems(2.)).border(px(2.))
                        .border_color(if folder_focused { p.accent } else { p.border })))
                    .child(pick))
                .child(div().flex_1().min_w_0().child(Input::new(&rule.extensions, |_, _, _, _| {}).appearance(false)
                    .rounded(radius::SMALL).bg(p.content).h(rems(2.)).border(px(2.))
                    .border_color(if ext_focused { p.accent } else { p.border }))));
        }
        (body, Colors {
            card: p.card, text: p.text, border: p.border, danger: p.danger,
            normal: [p.card, p.card.blend(p.hover), p.card.blend(p.pressed)],
            accent: [p.accent, p.accent.opacity(0.9), p.accent.opacity(0.8)], accent_text: p.accent_text,
        })
    }

    fn submit(&self, cx: &mut App) -> std::result::Result<(), &'static str> {
        let mut map = serde_json::Map::new();
        for rule in &self.rules {
            let folder = rule.folder.read(cx).value().trim().to_owned();
            if folder.is_empty() || folder.contains('\0') {
                return Err("Enter a folder name or path for every file type.");
            }
            let name = rule.name.read(cx).value().trim().to_owned();
            let name = if name.is_empty() { leaf_of(&folder) } else { name };
            if name.contains('\0') {
                return Err("Enter a display name for every file type.");
            }
            let extensions = parse_extensions(&rule.extensions.read(cx).value())?;
            map.insert(rule.label.to_owned(), json!({ "name": name, "folder": folder, "extensions": extensions }));
        }
        let options = json!({ "hd-sort-rules": Value::Object(map) });
        self.owner.update(cx, |v, cx| {
            v.run_change(move |client| client.rpc("aria2.changeGlobalOption", vec![options]).map(|_| ()), cx);
        }).map_err(|_| "The window closed.")
    }
}

impl Downloads {
    pub(super) fn edit_sort_rules(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.busy || self.dialog.is_some() || self.client.is_none() { return; }
        let rules = SortRules::from_json(self.state.options.get("hd-sort-rules"));
        let mut fields = Vec::new();
        for category in rules.categories() {
            let name = cx.new(|cx| {
                let mut input = InputState::new(window, cx).placeholder("Name");
                input.set_context_menu_enabled(false);
                input.set_value(category.name.clone(), window, cx);
                input
            });
            let folder = cx.new(|cx| {
                let mut input = InputState::new(window, cx).placeholder("Folder");
                input.set_context_menu_enabled(false);
                input.set_value(category.folder.clone(), window, cx);
                input
            });
            let extensions = cx.new(|cx| {
                let mut input = InputState::new(window, cx).placeholder("mp4, mkv, ...");
                input.set_context_menu_enabled(false);
                input.set_value(category.extensions.join(", "), window, cx);
                input
            });
            fields.push(RuleField { label: category.label, name, folder, extensions });
        }
        fields[0].folder.update(cx, |s, cx| s.select_all(window, cx));
        let owner = cx.weak_entity();
        let form = SortEditor { rules: fields, owner: owner.clone(), palette: self.look.palette };
        self.dialog = Some(Dialog::open(form, "Folders by file type", "Cancel", "Save", ScrollbarMode::Hover, window, cx, move |cx| {
            let _ = owner.update(cx, |v, cx| { v.dialog = None; cx.notify(); });
        }));
        cx.notify();
    }
}
