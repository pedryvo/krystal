//! Classic KCalc-inspired standard and basic scientific calculator (`CalcApp`).

use std::process::{Command, Stdio};

use theme_engine::vector::parse_hex_color;
use theme_engine::{
    RenderContext, RenderRect, ScaledMetrics, SemanticSurface, TextEngine, TextStyle, ThemeError,
    ThemeManifest, VectorThemeRenderer, WindowApp, WindowKeyEvent, WindowKeyState,
    WindowPointerButton, WindowPointerEvent, WindowPointerKind,
};
use tiny_skia::Pixmap;

use crate::ui_helpers::{
    KEYSYM_BACKSPACE, KEYSYM_DELETE, KEYSYM_ESCAPE, KEYSYM_KP_ENTER, KEYSYM_RETURN,
    composite_pixmap, draw_rounded_box, draw_text, parse_rgba_bytes, rect_contains,
    render_themed_button, render_window_chrome,
};

/// Single evaluated expression entry in calculator history.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CalcHistoryEntry {
    pub expression: String,
    pub result: String,
}

#[derive(Debug, Clone)]
struct ButtonHitbox {
    rect: RenderRect,
    action: CalcButton,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum CalcButton {
    Token(&'static str),
    Backspace,
    Clear,
    Evaluate,
    CopyResult,
}

/// Classic KCalc-inspired calculator implementing [`WindowApp`].
pub struct CalcApp {
    manifest: ThemeManifest,
    renderer: VectorThemeRenderer,
    text_engine: TextEngine,
    logical_width: u32,
    logical_height: u32,
    scale_factor: f32,
    expression: String,
    display_value: String,
    error_state: bool,
    history: Vec<CalcHistoryEntry>,
    last_copied: Option<String>,
    hovered_idx: Option<usize>,
    pressed_idx: Option<usize>,
    hitboxes: Vec<ButtonHitbox>,
}

impl Default for CalcApp {
    fn default() -> Self {
        Self::new(ThemeManifest::plastik_2026())
    }
}

impl CalcApp {
    /// Creates a new `CalcApp` styled by `manifest`.
    pub fn new(manifest: ThemeManifest) -> Self {
        let renderer = VectorThemeRenderer::new(manifest.clone());
        let text_engine = TextEngine::from_manifest(&manifest);
        Self {
            manifest,
            renderer,
            text_engine,
            logical_width: 360,
            logical_height: 480,
            scale_factor: 1.0,
            expression: String::new(),
            display_value: "0".to_string(),
            error_state: false,
            history: Vec::new(),
            last_copied: None,
            hovered_idx: None,
            pressed_idx: None,
            hitboxes: Vec::new(),
        }
    }

    /// Returns the current expression string.
    pub fn expression(&self) -> &str {
        &self.expression
    }

    /// Returns the current display value string.
    pub fn display_value(&self) -> &str {
        &self.display_value
    }

    /// Returns the evaluation history (oldest to newest).
    pub fn history(&self) -> &[CalcHistoryEntry] {
        &self.history
    }

    /// Returns the most recently copied value, if any.
    pub fn last_copied(&self) -> Option<&str> {
        self.last_copied.as_deref()
    }

    /// Appends a token (digit, operator, or function prefix) to the expression.
    pub fn push_token(&mut self, token: &str) {
        if self.error_state {
            self.expression.clear();
            self.error_state = false;
        }
        self.expression.push_str(token);
        self.display_value = if self.expression.is_empty() {
            "0".to_string()
        } else {
            self.expression.clone()
        };
    }

    /// Deletes the last character from the current expression.
    pub fn backspace(&mut self) {
        if self.error_state {
            self.clear();
            return;
        }
        self.expression.pop();
        self.display_value = if self.expression.is_empty() {
            "0".to_string()
        } else {
            self.expression.clone()
        };
    }

    /// Clears the active expression and display.
    pub fn clear(&mut self) {
        self.expression.clear();
        self.display_value = "0".to_string();
        self.error_state = false;
    }

    /// Evaluates the current expression, updating display and history.
    pub fn evaluate(&mut self) {
        let expr = self.expression.trim().to_string();
        if expr.is_empty() {
            return;
        }
        match evaluate_expression(&expr) {
            Ok(val) => {
                let formatted = format_number(val);
                self.history.push(CalcHistoryEntry {
                    expression: expr,
                    result: formatted.clone(),
                });
                if self.history.len() > 20 {
                    self.history.remove(0);
                }
                self.expression = formatted.clone();
                self.display_value = formatted;
                self.error_state = false;
            }
            Err(err) => {
                self.display_value = err;
                self.error_state = true;
            }
        }
    }

    /// Copies the current display value into `last_copied` and attempts `wl-copy` if present.
    pub fn copy_result_to_clipboard(&mut self) -> Result<(), String> {
        let value = self.display_value.clone();
        self.last_copied = Some(value.clone());

        if let Ok(mut child) = Command::new("wl-copy")
            .stdin(Stdio::piped())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
        {
            if let Some(mut stdin) = child.stdin.take() {
                use std::io::Write;
                let _ = stdin.write_all(value.as_bytes());
            }
            let _ = child.wait();
        }
        Ok(())
    }

    fn apply_button(&mut self, action: CalcButton) {
        match action {
            CalcButton::Token(tok) => self.push_token(tok),
            CalcButton::Backspace => self.backspace(),
            CalcButton::Clear => self.clear(),
            CalcButton::Evaluate => self.evaluate(),
            CalcButton::CopyResult => {
                let _ = self.copy_result_to_clipboard();
            }
        }
    }
}

impl WindowApp for CalcApp {
    fn title(&self) -> &str {
        "KCalc"
    }

    fn initial_size(&self) -> (u32, u32) {
        (self.logical_width, self.logical_height)
    }

    fn render(&mut self, ctx: &RenderContext) -> Result<Pixmap, ThemeError> {
        let w = ctx.physical_width.max(1);
        let h = ctx.physical_height.max(1);
        let mut pixmap = Pixmap::new(w, h)
            .ok_or_else(|| ThemeError::Render("failed to allocate CalcApp pixmap".to_string()))?;

        let content = render_window_chrome(
            &mut pixmap,
            &self.renderer,
            &mut self.text_engine,
            &self.manifest,
            ctx,
            "KCalc",
        )?;

        let metrics = ScaledMetrics::from_manifest(&self.manifest, ctx);
        let gap = (metrics.padding * 0.75).round().max(2.0) as i32;
        let radius = metrics.corner_radius;
        let border_w = metrics.border_width.max(1.0);

        let panel_col = parse_hex_color(&self.manifest.colors.panel)?;
        let surface_col = parse_hex_color(&self.manifest.colors.surface)?;
        let border_col = parse_hex_color(&self.manifest.colors.border)?;
        let text_rgba = parse_rgba_bytes(&self.manifest.colors.text)?;
        let muted_rgba = parse_rgba_bytes(&self.manifest.colors.text_muted)?;

        // History + LCD display area (top ~30% of content).
        let display_h = ((content.height as f32 * 0.28).round() as u32).max(48);
        let display_rect = RenderRect {
            x: content.x,
            y: content.y,
            width: content.width,
            height: display_h,
        };
        let card = self
            .renderer
            .render_surface_to_pixmap(ctx, SemanticSurface::Card, display_rect)?;
        composite_pixmap(&mut pixmap, &card, display_rect.x, display_rect.y);

        // Inner LCD inset box.
        let inset_pad = (metrics.padding * 0.6).round() as i32;
        let lcd_rect = RenderRect {
            x: display_rect.x + inset_pad,
            y: display_rect.y + inset_pad,
            width: (display_rect.width as i32 - inset_pad * 2).max(1) as u32,
            height: (display_rect.height as i32 - inset_pad * 2).max(1) as u32,
        };
        draw_rounded_box(
            &mut pixmap,
            lcd_rect,
            radius * 0.75,
            surface_col,
            Some((border_col, border_w)),
        );

        // Recent history lines (up to 2).
        let small_style = TextStyle::from_manifest(&self.manifest)
            .with_monospace(true)
            .with_size_multiplier(
                self.manifest.text.type_scale.caption_pt / self.manifest.text.base_size_pt.max(1.0),
            );
        let mut hist_y = lcd_rect.y + inset_pad / 2;
        let start_hist = self.history.len().saturating_sub(2);
        for entry in &self.history[start_hist..] {
            let line = format!("{} = {}", entry.expression, entry.result);
            draw_text(
                &mut pixmap,
                &mut self.text_engine,
                &line,
                &small_style,
                ctx.scale_factor,
                muted_rgba,
                lcd_rect.x + inset_pad,
                hist_y,
            );
            hist_y += ctx.scale_px_rounded(14.0) as i32;
        }

        // Main display value (right-aligned at bottom of LCD).
        let display_style = TextStyle::from_manifest(&self.manifest)
            .with_monospace(true)
            .with_size_multiplier(
                self.manifest.text.type_scale.display_pt / self.manifest.text.base_size_pt.max(1.0),
            );
        let disp_raster = self.text_engine.rasterize_text_with_style(
            &self.display_value,
            &display_style,
            ctx.scale_factor,
            text_rgba,
        );
        if disp_raster.width > 0 && disp_raster.height > 0 {
            let dx = (lcd_rect.x + lcd_rect.width as i32
                - inset_pad
                - disp_raster.width as i32)
                .max(lcd_rect.x + inset_pad);
            let dy = (lcd_rect.y + lcd_rect.height as i32
                - inset_pad / 2
                - disp_raster.height as i32)
                .max(lcd_rect.y);
            crate::ui_helpers::blit_rgba_over(
                &mut pixmap,
                &disp_raster.pixels,
                disp_raster.width,
                disp_raster.height,
                dx,
                dy,
            );
        }

        // Toolbar row with Copy button + status.
        self.hitboxes.clear();
        let toolbar_y = display_rect.y + display_rect.height as i32 + gap;
        let toolbar_h = ctx.scale_px_rounded(28.0).max(20);
        let copy_w = ctx.scale_px_rounded(76.0).min(content.width);
        let copy_rect = RenderRect {
            x: content.x + content.width as i32 - copy_w as i32,
            y: toolbar_y,
            width: copy_w,
            height: toolbar_h,
        };
        let copy_idx = self.hitboxes.len();
        self.hitboxes.push(ButtonHitbox {
            rect: copy_rect,
            action: CalcButton::CopyResult,
        });
        render_themed_button(
            &mut pixmap,
            &self.renderer,
            &mut self.text_engine,
            &self.manifest,
            ctx,
            copy_rect,
            "Copy",
            self.pressed_idx == Some(copy_idx),
            self.hovered_idx == Some(copy_idx),
            false,
        )?;

        if let Some(copied) = &self.last_copied {
            let status = format!("Copied: {copied}");
            draw_text(
                &mut pixmap,
                &mut self.text_engine,
                &status,
                &small_style,
                ctx.scale_factor,
                muted_rgba,
                content.x,
                toolbar_y + ctx.scale_px_rounded(6.0) as i32,
            );
        } else {
            draw_rounded_box(
                &mut pixmap,
                RenderRect {
                    x: content.x,
                    y: toolbar_y + (toolbar_h as i32 / 2),
                    width: (content.width as i32 - copy_w as i32 - gap).max(1) as u32,
                    height: 1,
                },
                0.0,
                panel_col,
                None,
            );
        }

        // Keypad grid: 5 rows x 5 columns.
        let grid_y = toolbar_y + toolbar_h as i32 + gap;
        let grid_h = (content.y + content.height as i32 - grid_y).max(20) as u32;
        let rows: [[(&str, CalcButton, bool); 5]; 5] = [
            [
                ("sin", CalcButton::Token("sin("), false),
                ("cos", CalcButton::Token("cos("), false),
                ("sqrt", CalcButton::Token("sqrt("), false),
                ("pow", CalcButton::Token("pow("), false),
                ("%", CalcButton::Token("%"), false),
            ],
            [
                ("7", CalcButton::Token("7"), false),
                ("8", CalcButton::Token("8"), false),
                ("9", CalcButton::Token("9"), false),
                ("/", CalcButton::Token("/"), false),
                ("C", CalcButton::Clear, false),
            ],
            [
                ("4", CalcButton::Token("4"), false),
                ("5", CalcButton::Token("5"), false),
                ("6", CalcButton::Token("6"), false),
                ("*", CalcButton::Token("*"), false),
                ("DEL", CalcButton::Backspace, false),
            ],
            [
                ("1", CalcButton::Token("1"), false),
                ("2", CalcButton::Token("2"), false),
                ("3", CalcButton::Token("3"), false),
                ("-", CalcButton::Token("-"), false),
                ("(", CalcButton::Token("("), false),
            ],
            [
                ("0", CalcButton::Token("0"), false),
                (".", CalcButton::Token("."), false),
                ("=", CalcButton::Evaluate, true),
                ("+", CalcButton::Token("+"), false),
                (")", CalcButton::Token(")"), false),
            ],
        ];

        let cols = 5_i32;
        let row_count = 5_i32;
        let cell_w = ((content.width as i32 - gap * (cols - 1)) / cols).max(16) as u32;
        let cell_h = ((grid_h as i32 - gap * (row_count - 1)) / row_count).max(16) as u32;

        for (r_idx, row) in rows.iter().enumerate() {
            for (c_idx, &(label, action, is_accent)) in row.iter().enumerate() {
                let bx = content.x + c_idx as i32 * (cell_w as i32 + gap);
                let by = grid_y + r_idx as i32 * (cell_h as i32 + gap);
                let rect = RenderRect {
                    x: bx,
                    y: by,
                    width: cell_w,
                    height: cell_h,
                };
                let idx = self.hitboxes.len();
                self.hitboxes.push(ButtonHitbox { rect, action });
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
                    self.apply_button(action);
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
            && txt.eq_ignore_ascii_case("c")
        {
            let _ = self.copy_result_to_clipboard();
            return true;
        }
        match event.keysym {
            KEYSYM_RETURN | KEYSYM_KP_ENTER => {
                self.evaluate();
                true
            }
            KEYSYM_BACKSPACE => {
                self.backspace();
                true
            }
            KEYSYM_ESCAPE | KEYSYM_DELETE => {
                self.clear();
                true
            }
            _ => {
                if let Some(txt) = &event.utf8 {
                    for ch in txt.chars() {
                        if ch == '=' {
                            self.evaluate();
                            return true;
                        }
                        if ch.is_ascii_digit()
                            || matches!(
                                ch,
                                '.' | '+' | '-' | '*' | '/' | '^' | '%' | '(' | ')' | ','
                            )
                            || ch.is_ascii_alphabetic()
                        {
                            let mut buf = [0u8; 4];
                            self.push_token(ch.encode_utf8(&mut buf));
                        }
                    }
                    return true;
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

/// Evaluates a mathematical expression supporting `+`, `-`, `*`, `/`, `^`, postfix `%`,
/// parentheses, and `sin`, `cos`, `sqrt`, `pow(a, b)`.
pub fn evaluate_expression(input: &str) -> Result<f64, String> {
    let tokens = tokenize(input)?;
    if tokens.is_empty() {
        return Err("Empty".to_string());
    }
    let mut parser = Parser { tokens, pos: 0 };
    let value = parser.parse_expr()?;
    if parser.pos < parser.tokens.len() {
        return Err("Syntax error".to_string());
    }
    if !value.is_finite() {
        return Err("Math error".to_string());
    }
    Ok(value)
}

fn format_number(v: f64) -> String {
    if (v - v.round()).abs() < 1e-12 && v.abs() < 1e15 {
        format!("{}", v.round() as i64)
    } else {
        let s = format!("{v:.10}");
        let trimmed = s.trim_end_matches('0').trim_end_matches('.');
        if trimmed == "-0" {
            "0".to_string()
        } else {
            trimmed.to_string()
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
enum Token {
    Num(f64),
    Ident(String),
    Plus,
    Minus,
    Star,
    Slash,
    Percent,
    Caret,
    LParen,
    RParen,
    Comma,
}

fn tokenize(input: &str) -> Result<Vec<Token>, String> {
    let mut out = Vec::new();
    let chars: Vec<char> = input.chars().collect();
    let mut i = 0;
    while i < chars.len() {
        let ch = chars[i];
        if ch.is_whitespace() {
            i += 1;
            continue;
        }
        if ch.is_ascii_digit() || ch == '.' {
            let start = i;
            let mut dot_seen = ch == '.';
            i += 1;
            while i < chars.len() {
                let c = chars[i];
                if c.is_ascii_digit() {
                    i += 1;
                } else if c == '.' && !dot_seen {
                    dot_seen = true;
                    i += 1;
                } else {
                    break;
                }
            }
            let num_str: String = chars[start..i].iter().collect();
            let val: f64 = num_str.parse().map_err(|_| "Invalid number".to_string())?;
            out.push(Token::Num(val));
            continue;
        }
        if ch.is_ascii_alphabetic() {
            let start = i;
            i += 1;
            while i < chars.len() && chars[i].is_ascii_alphanumeric() {
                i += 1;
            }
            let ident: String = chars[start..i].iter().collect();
            out.push(Token::Ident(ident.to_ascii_lowercase()));
            continue;
        }
        let tok = match ch {
            '+' => Token::Plus,
            '-' => Token::Minus,
            '*' => Token::Star,
            '/' => Token::Slash,
            '%' => Token::Percent,
            '^' => Token::Caret,
            '(' => Token::LParen,
            ')' => Token::RParen,
            ',' => Token::Comma,
            _ => return Err("Syntax error".to_string()),
        };
        out.push(tok);
        i += 1;
    }
    Ok(out)
}

struct Parser {
    tokens: Vec<Token>,
    pos: usize,
}

impl Parser {
    fn peek(&self) -> Option<&Token> {
        self.tokens.get(self.pos)
    }

    fn next(&mut self) -> Option<Token> {
        let tok = self.tokens.get(self.pos).cloned();
        if tok.is_some() {
            self.pos += 1;
        }
        tok
    }

    fn parse_expr(&mut self) -> Result<f64, String> {
        let mut lhs = self.parse_term()?;
        while let Some(tok) = self.peek() {
            match tok {
                Token::Plus => {
                    self.next();
                    lhs += self.parse_term()?;
                }
                Token::Minus => {
                    self.next();
                    lhs -= self.parse_term()?;
                }
                _ => break,
            }
        }
        Ok(lhs)
    }

    fn parse_term(&mut self) -> Result<f64, String> {
        let mut lhs = self.parse_power()?;
        while let Some(tok) = self.peek() {
            match tok {
                Token::Star => {
                    self.next();
                    lhs *= self.parse_power()?;
                }
                Token::Slash => {
                    self.next();
                    let rhs = self.parse_power()?;
                    if rhs == 0.0 {
                        return Err("Division by zero".to_string());
                    }
                    lhs /= rhs;
                }
                _ => break,
            }
        }
        Ok(lhs)
    }

    fn parse_power(&mut self) -> Result<f64, String> {
        let base = self.parse_unary()?;
        if matches!(self.peek(), Some(Token::Caret)) {
            self.next();
            let exp = self.parse_power()?;
            return Ok(base.powf(exp));
        }
        Ok(base)
    }

    fn parse_unary(&mut self) -> Result<f64, String> {
        match self.peek() {
            Some(Token::Plus) => {
                self.next();
                self.parse_unary()
            }
            Some(Token::Minus) => {
                self.next();
                Ok(-self.parse_unary()?)
            }
            _ => self.parse_postfix(),
        }
    }

    fn parse_postfix(&mut self) -> Result<f64, String> {
        let mut val = self.parse_primary()?;
        while matches!(self.peek(), Some(Token::Percent)) {
            self.next();
            val /= 100.0;
        }
        Ok(val)
    }

    fn parse_primary(&mut self) -> Result<f64, String> {
        match self.next() {
            Some(Token::Num(n)) => Ok(n),
            Some(Token::LParen) => {
                let inner = self.parse_expr()?;
                match self.next() {
                    Some(Token::RParen) => Ok(inner),
                    _ => Err("Missing ')'".to_string()),
                }
            }
            Some(Token::Ident(name)) => {
                if name == "pi" {
                    return Ok(std::f64::consts::PI);
                }
                if name == "e" {
                    return Ok(std::f64::consts::E);
                }
                if !matches!(self.next(), Some(Token::LParen)) {
                    return Err("Expected '('".to_string());
                }
                let arg1 = self.parse_expr()?;
                if name == "pow" {
                    if !matches!(self.next(), Some(Token::Comma)) {
                        return Err("pow(a, b) requires 2 args".to_string());
                    }
                    let arg2 = self.parse_expr()?;
                    if !matches!(self.next(), Some(Token::RParen)) {
                        return Err("Missing ')'".to_string());
                    }
                    return Ok(arg1.powf(arg2));
                }
                if !matches!(self.next(), Some(Token::RParen)) {
                    return Err("Missing ')'".to_string());
                }
                match name.as_str() {
                    "sin" => Ok(arg1.sin()),
                    "cos" => Ok(arg1.cos()),
                    "sqrt" => {
                        if arg1 < 0.0 {
                            Err("Domain error".to_string())
                        } else {
                            Ok(arg1.sqrt())
                        }
                    }
                    _ => Err(format!("Unknown fn: {name}")),
                }
            }
            _ => Err("Syntax error".to_string()),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use theme_engine::{WindowHost, WindowModifiers};

    #[test]
    fn evaluates_standard_and_scientific_expressions() {
        assert_eq!(evaluate_expression("2 + 3 * 4").unwrap(), 14.0);
        assert_eq!(evaluate_expression("(2 + 3) * 4").unwrap(), 20.0);
        assert_eq!(evaluate_expression("sqrt(144)").unwrap(), 12.0);
        assert_eq!(evaluate_expression("pow(2, 10)").unwrap(), 1024.0);
        assert_eq!(evaluate_expression("2 ^ 3 ^ 2").unwrap(), 512.0);
        assert!((evaluate_expression("sin(0) + cos(0)").unwrap() - 1.0).abs() < 1e-12);
        assert!((evaluate_expression("50% * 200").unwrap() - 100.0).abs() < 1e-12);
    }

    #[test]
    fn keyboard_input_history_and_clipboard_helper() {
        let mut calc = CalcApp::default();
        for ch in ["1", "2", "+", "8"] {
            calc.on_key_event(WindowKeyEvent {
                state: WindowKeyState::Pressed,
                raw_code: 0,
                keysym: ch.as_bytes()[0] as u32,
                utf8: Some(ch.to_string()),
                modifiers: WindowModifiers::default(),
            });
        }
        calc.on_key_event(WindowKeyEvent {
            state: WindowKeyState::Pressed,
            raw_code: 0,
            keysym: KEYSYM_RETURN,
            utf8: None,
            modifiers: WindowModifiers::default(),
        });
        assert_eq!(calc.display_value(), "20");
        assert_eq!(calc.history().len(), 1);
        assert_eq!(calc.history()[0].expression, "12+8");
        assert_eq!(calc.history()[0].result, "20");

        calc.copy_result_to_clipboard().unwrap();
        assert_eq!(calc.last_copied(), Some("20"));
    }

    #[test]
    fn window_host_render_once_headless_1x_and_15x() {
        let mut app = CalcApp::default();
        app.push_token("sqrt(9)+pow(2,3)");
        app.evaluate();

        let px_1x = WindowHost::render_once_headless(&mut app, 360, 480, 1.0)
            .expect("render 1.0x");
        assert_eq!((px_1x.width(), px_1x.height()), (360, 480));

        let px_15x = WindowHost::render_once_headless(&mut app, 360, 480, 1.5)
            .expect("render 1.5x");
        assert_eq!((px_15x.width(), px_15x.height()), (540, 720));
    }
}
