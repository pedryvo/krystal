//! Lightweight sticky-notes / Markdown quick-notes editor (`NotesApp`) synced with `notes.md`.

use std::env;
use std::fs;
use std::path::{Path, PathBuf};

use theme_engine::vector::parse_hex_color;
use theme_engine::{
    RenderContext, RenderRect, ScaledMetrics, SemanticSurface, TextEngine, TextStyle, ThemeError,
    ThemeManifest, VectorThemeRenderer, WindowApp, WindowKeyEvent, WindowKeyState,
    WindowPointerButton, WindowPointerEvent, WindowPointerKind,
};
use tiny_skia::Pixmap;

use crate::ui_helpers::{
    KEYSYM_BACKSPACE, KEYSYM_DOWN, KEYSYM_KP_ENTER, KEYSYM_RETURN, KEYSYM_TAB, KEYSYM_UP,
    composite_pixmap, draw_rounded_box, draw_text, parse_rgba_bytes, rect_contains,
    render_themed_button, render_window_chrome,
};

/// Single Markdown note entry.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NoteItem {
    pub title: String,
    pub body: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum EditorFocus {
    Title,
    Body,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum NotesAction {
    AddNote,
    DeleteNote,
    SaveNotes,
    SelectNote(usize),
    FocusTitle,
    FocusBody,
}

#[derive(Debug, Clone)]
struct Hitbox {
    rect: RenderRect,
    action: NotesAction,
}

/// Lightweight sticky-notes / Markdown quick-notes editor implementing [`WindowApp`].
pub struct NotesApp {
    manifest: ThemeManifest,
    renderer: VectorThemeRenderer,
    text_engine: TextEngine,
    logical_width: u32,
    logical_height: u32,
    scale_factor: f32,
    storage_path: PathBuf,
    notes: Vec<NoteItem>,
    selected_index: usize,
    focus: EditorFocus,
    dirty: bool,
    hovered_idx: Option<usize>,
    pressed_idx: Option<usize>,
    hitboxes: Vec<Hitbox>,
}

impl Default for NotesApp {
    fn default() -> Self {
        Self::new(ThemeManifest::plastik_2026())
    }
}

impl NotesApp {
    /// Creates a `NotesApp` synced with `~/.local/share/krystal/notes.md`.
    pub fn new(manifest: ThemeManifest) -> Self {
        Self::with_storage_path(manifest, default_notes_path())
    }

    /// Creates a `NotesApp` synced with a custom Markdown file path (useful for tests).
    pub fn with_storage_path(manifest: ThemeManifest, storage_path: PathBuf) -> Self {
        let renderer = VectorThemeRenderer::new(manifest.clone());
        let text_engine = TextEngine::from_manifest(&manifest);
        let mut app = Self {
            manifest,
            renderer,
            text_engine,
            logical_width: 640,
            logical_height: 440,
            scale_factor: 1.0,
            storage_path,
            notes: Vec::new(),
            selected_index: 0,
            focus: EditorFocus::Body,
            dirty: false,
            hovered_idx: None,
            pressed_idx: None,
            hitboxes: Vec::new(),
        };
        let _ = app.load_from_disk();
        if app.notes.is_empty() {
            app.notes.push(NoteItem {
                title: "Quick Note".to_string(),
                body: "- Write Markdown notes here".to_string(),
            });
        }
        app
    }

    /// Returns the path of the synced `notes.md` file.
    pub fn storage_path(&self) -> &Path {
        &self.storage_path
    }

    /// Returns all notes in memory.
    pub fn notes(&self) -> &[NoteItem] {
        &self.notes
    }

    /// Returns the currently selected note index.
    pub fn selected_index(&self) -> usize {
        self.selected_index
    }

    /// Returns the currently selected note, if any.
    pub fn selected_note(&self) -> Option<&NoteItem> {
        self.notes.get(self.selected_index)
    }

    /// Adds a new note, selects it, and saves to disk.
    pub fn add_note(&mut self, title: impl Into<String>, body: impl Into<String>) -> usize {
        let title = title.into();
        let body = body.into();
        self.notes.push(NoteItem {
            title: if title.trim().is_empty() {
                format!("Note {}", self.notes.len() + 1)
            } else {
                title
            },
            body,
        });
        self.selected_index = self.notes.len() - 1;
        self.dirty = true;
        let _ = self.save_to_disk();
        self.selected_index
    }

    /// Deletes the currently selected note and saves to disk.
    /// Returns `true` if a note was removed.
    pub fn delete_selected_note(&mut self) -> bool {
        if self.notes.is_empty() {
            return false;
        }
        self.notes.remove(self.selected_index);
        if self.selected_index >= self.notes.len() && !self.notes.is_empty() {
            self.selected_index = self.notes.len() - 1;
        } else if self.notes.is_empty() {
            self.selected_index = 0;
        }
        self.dirty = true;
        let _ = self.save_to_disk();
        true
    }

    /// Selects a note by index if in bounds.
    pub fn select_note(&mut self, index: usize) -> bool {
        if index < self.notes.len() {
            self.selected_index = index;
            true
        } else {
            false
        }
    }

    /// Loads notes from `self.storage_path`. Missing files leave `notes` empty without error.
    pub fn load_from_disk(&mut self) -> std::io::Result<()> {
        match fs::read_to_string(&self.storage_path) {
            Ok(content) => {
                self.notes = parse_markdown_notes(&content);
                if self.selected_index >= self.notes.len() {
                    self.selected_index = 0;
                }
                self.dirty = false;
                Ok(())
            }
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => {
                self.notes.clear();
                self.selected_index = 0;
                self.dirty = false;
                Ok(())
            }
            Err(err) => Err(err),
        }
    }

    /// Serializes all notes as Markdown and writes them to `self.storage_path`.
    pub fn save_to_disk(&mut self) -> std::io::Result<()> {
        if let Some(parent) = self.storage_path.parent()
            && !parent.as_os_str().is_empty()
        {
            fs::create_dir_all(parent)?;
        }
        let serialized = serialize_markdown_notes(&self.notes);
        fs::write(&self.storage_path, serialized)?;
        self.dirty = false;
        Ok(())
    }

    fn apply_action(&mut self, action: NotesAction) {
        match action {
            NotesAction::AddNote => {
                let n = self.notes.len() + 1;
                self.add_note(format!("Note {n}"), String::new());
            }
            NotesAction::DeleteNote => {
                self.delete_selected_note();
            }
            NotesAction::SaveNotes => {
                let _ = self.save_to_disk();
            }
            NotesAction::SelectNote(idx) => {
                self.select_note(idx);
            }
            NotesAction::FocusTitle => {
                self.focus = EditorFocus::Title;
            }
            NotesAction::FocusBody => {
                self.focus = EditorFocus::Body;
            }
        }
    }
}

impl WindowApp for NotesApp {
    fn title(&self) -> &str {
        "KNotes"
    }

    fn initial_size(&self) -> (u32, u32) {
        (self.logical_width, self.logical_height)
    }

    fn render(&mut self, ctx: &RenderContext) -> Result<Pixmap, ThemeError> {
        let w = ctx.physical_width.max(1);
        let h = ctx.physical_height.max(1);
        let mut pixmap = Pixmap::new(w, h)
            .ok_or_else(|| ThemeError::Render("failed to allocate NotesApp pixmap".to_string()))?;

        let content = render_window_chrome(
            &mut pixmap,
            &self.renderer,
            &mut self.text_engine,
            &self.manifest,
            ctx,
            "KNotes",
        )?;

        let metrics = ScaledMetrics::from_manifest(&self.manifest, ctx);
        let gap = (metrics.padding * 0.75).round().max(2.0) as i32;
        let radius = metrics.corner_radius;
        let border_w = metrics.border_width.max(1.0);

        let surface_col = parse_hex_color(&self.manifest.colors.surface)?;
        let panel_col = parse_hex_color(&self.manifest.colors.panel)?;
        let accent_col = parse_hex_color(&self.manifest.colors.accent)?;
        let border_col = parse_hex_color(&self.manifest.colors.border)?;
        let text_rgba = parse_rgba_bytes(&self.manifest.colors.text)?;
        let text_accent_rgba = parse_rgba_bytes(&self.manifest.colors.text_on_accent)?;
        let muted_rgba = parse_rgba_bytes(&self.manifest.colors.text_muted)?;

        self.hitboxes.clear();

        // Top toolbar: + New, - Delete, Save, and file path hint.
        let toolbar_h = ctx.scale_px_rounded(28.0).max(20);
        let btn_w = ctx.scale_px_rounded(72.0);
        let add_rect = RenderRect {
            x: content.x,
            y: content.y,
            width: btn_w,
            height: toolbar_h,
        };
        let del_rect = RenderRect {
            x: add_rect.x + btn_w as i32 + gap,
            y: content.y,
            width: btn_w,
            height: toolbar_h,
        };
        let save_rect = RenderRect {
            x: del_rect.x + btn_w as i32 + gap,
            y: content.y,
            width: btn_w,
            height: toolbar_h,
        };

        for (rect, label, action, is_accent) in [
            (add_rect, "+ New", NotesAction::AddNote, true),
            (del_rect, "Delete", NotesAction::DeleteNote, false),
            (save_rect, "Save", NotesAction::SaveNotes, false),
        ] {
            let idx = self.hitboxes.len();
            self.hitboxes.push(Hitbox { rect, action });
            render_themed_button(
                &mut pixmap,
                &self.renderer,
                &mut self.text_engine,
                &self.manifest,
                ctx,
                rect,
                label,
                self.pressed_idx == Some(idx),
                self.hovered_idx == Some(idx),
                is_accent,
            )?;
        }

        let status_text = if self.dirty { "Modified" } else { "Synced" };
        let caption_style = TextStyle::from_manifest(&self.manifest).with_size_multiplier(
            self.manifest.text.type_scale.caption_pt / self.manifest.text.base_size_pt.max(1.0),
        );
        draw_text(
            &mut pixmap,
            &mut self.text_engine,
            status_text,
            &caption_style,
            ctx.scale_factor,
            muted_rgba,
            save_rect.x + save_rect.width as i32 + gap * 2,
            content.y + ctx.scale_px_rounded(6.0) as i32,
        );

        // Split pane below toolbar: Sidebar (32%) + Editor (68%).
        let split_y = content.y + toolbar_h as i32 + gap;
        let split_h = (content.y + content.height as i32 - split_y).max(20) as u32;
        let sidebar_w = ((content.width as f32 * 0.32).round() as u32).max(80);
        let editor_x = content.x + sidebar_w as i32 + gap;
        let editor_w = (content.width as i32 - sidebar_w as i32 - gap).max(80) as u32;

        let sidebar_rect = RenderRect {
            x: content.x,
            y: split_y,
            width: sidebar_w,
            height: split_h,
        };
        let sidebar_surf =
            self.renderer
                .render_surface_to_pixmap(ctx, SemanticSurface::Panel, sidebar_rect)?;
        composite_pixmap(&mut pixmap, &sidebar_surf, sidebar_rect.x, sidebar_rect.y);

        let item_h = ctx.scale_px_rounded(28.0).max(20);
        let item_pad = (metrics.padding * 0.5).round() as i32;
        let ui_style = TextStyle::from_manifest(&self.manifest);

        for (i, note) in self.notes.iter().enumerate() {
            let iy = sidebar_rect.y + item_pad + i as i32 * (item_h as i32 + item_pad / 2);
            if iy + item_h as i32 > sidebar_rect.y + sidebar_rect.height as i32 {
                break;
            }
            let item_rect = RenderRect {
                x: sidebar_rect.x + item_pad,
                y: iy,
                width: (sidebar_rect.width as i32 - item_pad * 2).max(1) as u32,
                height: item_h,
            };
            self.hitboxes.push(Hitbox {
                rect: item_rect,
                action: NotesAction::SelectNote(i),
            });
            let is_sel = i == self.selected_index;
            let fill = if is_sel { accent_col } else { surface_col };
            let fg = if is_sel { text_accent_rgba } else { text_rgba };
            draw_rounded_box(
                &mut pixmap,
                item_rect,
                radius * 0.75,
                fill,
                Some((border_col, border_w)),
            );
            draw_text(
                &mut pixmap,
                &mut self.text_engine,
                &note.title,
                &ui_style,
                ctx.scale_factor,
                fg,
                item_rect.x + item_pad,
                item_rect.y + ctx.scale_px_rounded(5.0) as i32,
            );
        }

        // Right editor card.
        let editor_rect = RenderRect {
            x: editor_x,
            y: split_y,
            width: editor_w,
            height: split_h,
        };
        let editor_surf =
            self.renderer
                .render_surface_to_pixmap(ctx, SemanticSurface::Card, editor_rect)?;
        composite_pixmap(&mut pixmap, &editor_surf, editor_rect.x, editor_rect.y);

        let title_h = ctx.scale_px_rounded(30.0).max(22);
        let title_rect = RenderRect {
            x: editor_rect.x + item_pad,
            y: editor_rect.y + item_pad,
            width: (editor_rect.width as i32 - item_pad * 2).max(1) as u32,
            height: title_h,
        };
        self.hitboxes.push(Hitbox {
            rect: title_rect,
            action: NotesAction::FocusTitle,
        });
        let title_border = if self.focus == EditorFocus::Title {
            accent_col
        } else {
            border_col
        };
        draw_rounded_box(
            &mut pixmap,
            title_rect,
            radius * 0.75,
            surface_col,
            Some((title_border, border_w)),
        );

        let body_y = title_rect.y + title_rect.height as i32 + item_pad;
        let body_h = (editor_rect.y + editor_rect.height as i32 - body_y - item_pad).max(20) as u32;
        let body_rect = RenderRect {
            x: title_rect.x,
            y: body_y,
            width: title_rect.width,
            height: body_h,
        };
        self.hitboxes.push(Hitbox {
            rect: body_rect,
            action: NotesAction::FocusBody,
        });
        let body_border = if self.focus == EditorFocus::Body {
            accent_col
        } else {
            border_col
        };
        draw_rounded_box(
            &mut pixmap,
            body_rect,
            radius * 0.75,
            panel_col,
            Some((body_border, border_w)),
        );

        if let Some(note) = self.notes.get(self.selected_index) {
            let title_style = TextStyle::from_manifest(&self.manifest).with_size_multiplier(
                self.manifest.text.type_scale.subtitle_pt
                    / self.manifest.text.base_size_pt.max(1.0),
            );
            let title_str = if self.focus == EditorFocus::Title {
                format!("{}|", note.title)
            } else {
                note.title.clone()
            };
            draw_text(
                &mut pixmap,
                &mut self.text_engine,
                &title_str,
                &title_style,
                ctx.scale_factor,
                text_rgba,
                title_rect.x + item_pad,
                title_rect.y + ctx.scale_px_rounded(5.0) as i32,
            );

            let mono_style = TextStyle::from_manifest(&self.manifest).with_monospace(true);
            let line_step = ctx.scale_px_rounded(18.0).max(12) as i32;
            let mut ly = body_rect.y + item_pad;
            let body_display = if self.focus == EditorFocus::Body {
                format!("{}|", note.body)
            } else {
                note.body.clone()
            };
            for line in body_display.split('\n') {
                if ly + line_step > body_rect.y + body_rect.height as i32 {
                    break;
                }
                draw_text(
                    &mut pixmap,
                    &mut self.text_engine,
                    line,
                    &mono_style,
                    ctx.scale_factor,
                    text_rgba,
                    body_rect.x + item_pad,
                    ly,
                );
                ly += line_step;
            }
        }

        Ok(pixmap)
    }

    fn on_pointer_event(&mut self, event: WindowPointerEvent) -> bool {
        let px = (event.x * f64::from(self.scale_factor)).round() as i32;
        let py = (event.y * f64::from(self.scale_factor)).round() as i32;
        let hit = self
            .hitboxes
            .iter()
            .position(|b| rect_contains(b.rect, px, py));

        match event.kind {
            WindowPointerKind::Motion => {
                if self.hovered_idx != hit {
                    self.hovered_idx = hit;
                    return true;
                }
                false
            }
            WindowPointerKind::Leave => {
                let changed = self.hovered_idx.is_some() || self.pressed_idx.is_some();
                self.hovered_idx = None;
                self.pressed_idx = None;
                changed
            }
            WindowPointerKind::Press {
                button: WindowPointerButton::Left,
            } => {
                self.pressed_idx = hit;
                hit.is_some()
            }
            WindowPointerKind::Release {
                button: WindowPointerButton::Left,
            } => {
                let was_pressed = self.pressed_idx.take();
                if let (Some(p_idx), Some(h_idx)) = (was_pressed, hit)
                    && p_idx == h_idx
                {
                    let action = self.hitboxes[h_idx].action;
                    self.apply_action(action);
                }
                was_pressed.is_some()
            }
            _ => false,
        }
    }

    fn on_key_event(&mut self, event: WindowKeyEvent) -> bool {
        if event.state != WindowKeyState::Pressed {
            return false;
        }
        if event.modifiers.ctrl
            && let Some(txt) = &event.utf8
        {
            if txt.eq_ignore_ascii_case("s") {
                let _ = self.save_to_disk();
                return true;
            }
            if txt.eq_ignore_ascii_case("n") {
                let n = self.notes.len() + 1;
                self.add_note(format!("Note {n}"), String::new());
                return true;
            }
        }
        match event.keysym {
            KEYSYM_TAB => {
                self.focus = match self.focus {
                    EditorFocus::Title => EditorFocus::Body,
                    EditorFocus::Body => EditorFocus::Title,
                };
                true
            }
            KEYSYM_UP if event.modifiers.alt => {
                if self.selected_index > 0 {
                    self.selected_index -= 1;
                    return true;
                }
                false
            }
            KEYSYM_DOWN if event.modifiers.alt => {
                if self.selected_index + 1 < self.notes.len() {
                    self.selected_index += 1;
                    return true;
                }
                false
            }
            KEYSYM_BACKSPACE => {
                if let Some(note) = self.notes.get_mut(self.selected_index) {
                    match self.focus {
                        EditorFocus::Title => {
                            note.title.pop();
                        }
                        EditorFocus::Body => {
                            note.body.pop();
                        }
                    }
                    self.dirty = true;
                    let _ = self.save_to_disk();
                    return true;
                }
                false
            }
            KEYSYM_RETURN | KEYSYM_KP_ENTER => {
                if let Some(note) = self.notes.get_mut(self.selected_index) {
                    if self.focus == EditorFocus::Body {
                        note.body.push('\n');
                        self.dirty = true;
                        let _ = self.save_to_disk();
                    } else {
                        self.focus = EditorFocus::Body;
                    }
                    return true;
                }
                false
            }
            _ => {
                if let Some(txt) = &event.utf8 {
                    let filtered: String = txt.chars().filter(|c| !c.is_control()).collect();
                    if filtered.is_empty() {
                        return false;
                    }
                    if let Some(note) = self.notes.get_mut(self.selected_index) {
                        match self.focus {
                            EditorFocus::Title => note.title.push_str(&filtered),
                            EditorFocus::Body => note.body.push_str(&filtered),
                        }
                        self.dirty = true;
                        let _ = self.save_to_disk();
                        return true;
                    }
                }
                false
            }
        }
    }

    fn on_resize(&mut self, width: u32, height: u32, scale_factor: f32) {
        self.logical_width = width.max(1);
        self.logical_height = height.max(1);
        if scale_factor.is_finite() && scale_factor > 0.0 {
            self.scale_factor = scale_factor;
        }
    }
}

/// Resolves `~/.local/share/krystal/notes.md` (respecting `XDG_DATA_HOME`).
pub fn default_notes_path() -> PathBuf {
    if let Ok(xdg) = env::var("XDG_DATA_HOME")
        && !xdg.trim().is_empty()
    {
        return PathBuf::from(xdg).join("krystal").join("notes.md");
    }
    let home = env::var("HOME").unwrap_or_else(|_| ".".to_string());
    PathBuf::from(home)
        .join(".local")
        .join("share")
        .join("krystal")
        .join("notes.md")
}

/// Parses a Markdown document split by `# <title>` headings into [`NoteItem`] entries.
pub fn parse_markdown_notes(markdown: &str) -> Vec<NoteItem> {
    let mut notes = Vec::new();
    let mut current_title: Option<String> = None;
    let mut current_body = Vec::new();

    for line in markdown.lines() {
        if let Some(heading) = line.strip_prefix("# ") {
            if let Some(title) = current_title.take() {
                notes.push(NoteItem {
                    title,
                    body: current_body.join("\n").trim_end().to_string(),
                });
                current_body.clear();
            }
            current_title = Some(heading.trim().to_string());
        } else if current_title.is_some() {
            current_body.push(line);
        } else if !line.trim().is_empty() {
            current_title = Some("Quick Note".to_string());
            current_body.push(line);
        }
    }

    if let Some(title) = current_title {
        notes.push(NoteItem {
            title,
            body: current_body.join("\n").trim_end().to_string(),
        });
    }

    notes
}

/// Serializes [`NoteItem`] entries into a `# <title>` Markdown document.
pub fn serialize_markdown_notes(notes: &[NoteItem]) -> String {
    let mut out = String::new();
    for (idx, note) in notes.iter().enumerate() {
        if idx > 0 {
            out.push_str("\n\n");
        }
        out.push_str("# ");
        out.push_str(note.title.trim());
        out.push('\n');
        if !note.body.is_empty() {
            out.push_str(note.body.trim_end());
            out.push('\n');
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::{SystemTime, UNIX_EPOCH};
    use theme_engine::WindowHost;

    fn temp_notes_path(name: &str) -> PathBuf {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        std::env::temp_dir().join(format!("krystal_notes_{name}_{nanos}.md"))
    }

    #[test]
    fn add_select_delete_and_markdown_sync() {
        let path = temp_notes_path("sync");
        {
            let mut app = NotesApp::with_storage_path(ThemeManifest::plastik_2026(), path.clone());
            assert_eq!(app.notes().len(), 1);
            let idx2 = app.add_note("Shopping", "- Milk\n- Coffee");
            assert_eq!(idx2, 1);
            assert!(app.select_note(0));
            assert_eq!(app.selected_note().unwrap().title, "Quick Note");
            assert!(app.select_note(1));
            assert_eq!(app.selected_note().unwrap().title, "Shopping");
        }

        // Reload from disk in a fresh instance.
        let mut reloaded = NotesApp::with_storage_path(ThemeManifest::plastik_2026(), path.clone());
        assert_eq!(reloaded.notes().len(), 2);
        assert_eq!(reloaded.notes()[1].title, "Shopping");
        assert_eq!(reloaded.notes()[1].body, "- Milk\n- Coffee");

        assert!(reloaded.select_note(0));
        assert!(reloaded.delete_selected_note());
        assert_eq!(reloaded.notes().len(), 1);
        assert_eq!(reloaded.notes()[0].title, "Shopping");

        let _ = fs::remove_file(path);
    }

    #[test]
    fn window_host_render_once_headless_1x_and_15x() {
        let path = temp_notes_path("render");
        let mut app = NotesApp::with_storage_path(ThemeManifest::plastik_2026(), path.clone());
        app.add_note("Design", "## Theme tokens\n- Plastik 2026");

        let px_1x = WindowHost::render_once_headless(&mut app, 640, 440, 1.0).expect("render 1.0x");
        assert_eq!((px_1x.width(), px_1x.height()), (640, 440));

        let px_15x =
            WindowHost::render_once_headless(&mut app, 640, 440, 1.5).expect("render 1.5x");
        assert_eq!((px_15x.width(), px_15x.height()), (960, 660));

        let _ = fs::remove_file(path);
    }
}
