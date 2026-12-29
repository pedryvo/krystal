//! KSysGuard mini (`SysMonApp`) with live `/proc/stat` & `/proc/meminfo` vector sparklines
//! and filterable process list with kill action.

use std::collections::VecDeque;
use std::process::Command;

use anyhow::{Context, bail};
use theme_engine::{
    RenderContext, SemanticSurface, TextEngine, TextStyle, ThemeError, ThemeManifest,
    VectorThemeRenderer, WindowApp, WindowKeyEvent, WindowKeyState, WindowPointerButton,
    WindowPointerEvent, WindowPointerKind,
};
use tiny_skia::{Color, FillRule, Paint, PathBuilder, Pixmap, Stroke, Transform};

use crate::common::{
    LogicalRect, ThemeColors, color_to_rgba, draw_button, draw_surface_rect, draw_text_at,
    draw_titlebar, fill_logical_rect, sanitize_scale, stroke_logical_rect,
};

const SPARKLINE_CAPACITY: usize = 60;

/// Aggregate CPU jiffies parsed from the `cpu ` line of `/proc/stat`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CpuTimes {
    pub user: u64,
    pub nice: u64,
    pub system: u64,
    pub idle: u64,
    pub iowait: u64,
    pub irq: u64,
    pub softirq: u64,
    pub steal: u64,
}

impl CpuTimes {
    pub fn total(self) -> u64 {
        self.user
            + self.nice
            + self.system
            + self.idle
            + self.iowait
            + self.irq
            + self.softirq
            + self.steal
    }

    pub fn idle_total(self) -> u64 {
        self.idle + self.iowait
    }
}

/// Parses the aggregate `cpu ` line from `/proc/stat`.
pub fn parse_proc_stat(content: &str) -> Option<CpuTimes> {
    let line = content
        .lines()
        .find(|l| l.starts_with("cpu ") || l.starts_with("cpu\t"))?;
    let mut parts = line.split_whitespace();
    let _label = parts.next()?;
    let nums: Vec<u64> = parts
        .take(8)
        .filter_map(|p| p.parse::<u64>().ok())
        .collect();
    if nums.len() < 4 {
        return None;
    }
    Some(CpuTimes {
        user: nums[0],
        nice: nums[1],
        system: nums[2],
        idle: nums[3],
        iowait: *nums.get(4).unwrap_or(&0),
        irq: *nums.get(5).unwrap_or(&0),
        softirq: *nums.get(6).unwrap_or(&0),
        steal: *nums.get(7).unwrap_or(&0),
    })
}

/// Computes normalized CPU utilization (`0.0..=1.0`) between two `/proc/stat` snapshots.
pub fn compute_cpu_usage(prev: &CpuTimes, curr: &CpuTimes) -> f32 {
    let total_delta = curr.total().saturating_sub(prev.total());
    if total_delta == 0 {
        return 0.0;
    }
    let idle_delta = curr.idle_total().saturating_sub(prev.idle_total());
    let active = total_delta.saturating_sub(idle_delta);
    (active as f32 / total_delta as f32).clamp(0.0, 1.0)
}

/// Memory statistics parsed from `/proc/meminfo` (in KiB).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct MemoryStats {
    pub total_kb: u64,
    pub available_kb: u64,
    pub used_kb: u64,
}

impl MemoryStats {
    pub fn usage_ratio(self) -> f32 {
        if self.total_kb == 0 {
            return 0.0;
        }
        (self.used_kb as f32 / self.total_kb as f32).clamp(0.0, 1.0)
    }
}

/// Parses `MemTotal`, `MemAvailable` (or `MemFree`) from `/proc/meminfo`.
pub fn parse_proc_meminfo(content: &str) -> Option<MemoryStats> {
    let mut total_kb = None;
    let mut available_kb = None;
    let mut free_kb = None;

    for line in content.lines() {
        let mut parts = line.split_whitespace();
        let Some(key) = parts.next() else {
            continue;
        };
        let Some(val_str) = parts.next() else {
            continue;
        };
        let Ok(val) = val_str.parse::<u64>() else {
            continue;
        };
        match key {
            "MemTotal:" => total_kb = Some(val),
            "MemAvailable:" => available_kb = Some(val),
            "MemFree:" => free_kb = Some(val),
            _ => {}
        }
    }

    let total = total_kb?;
    let avail = available_kb.or(free_kb).unwrap_or(0).min(total);
    let used = total.saturating_sub(avail);
    Some(MemoryStats {
        total_kb: total,
        available_kb: avail,
        used_kb: used,
    })
}

/// Summary of a Linux process from `/proc/<pid>`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProcessInfo {
    pub pid: u32,
    pub name: String,
    pub state: char,
    pub rss_kb: u64,
    pub threads: u32,
}

/// Mockable `/proc` reader and process signal trait.
pub trait ProcReader: Send + Sync {
    fn read_stat(&self) -> anyhow::Result<String>;
    fn read_meminfo(&self) -> anyhow::Result<String>;
    fn list_processes(&self) -> anyhow::Result<Vec<ProcessInfo>>;
    fn kill_process(&self, pid: u32) -> anyhow::Result<()>;
}

/// Production `/proc` reader for Linux.
#[derive(Debug, Default, Clone, Copy)]
pub struct LinuxProcReader;

impl ProcReader for LinuxProcReader {
    fn read_stat(&self) -> anyhow::Result<String> {
        std::fs::read_to_string("/proc/stat").context("failed to read /proc/stat")
    }

    fn read_meminfo(&self) -> anyhow::Result<String> {
        std::fs::read_to_string("/proc/meminfo").context("failed to read /proc/meminfo")
    }

    fn list_processes(&self) -> anyhow::Result<Vec<ProcessInfo>> {
        let mut out = Vec::new();
        let entries = std::fs::read_dir("/proc").context("failed to read /proc")?;
        for entry in entries.flatten() {
            let fname = entry.file_name();
            let Some(pid_str) = fname.to_str() else {
                continue;
            };
            let Ok(pid) = pid_str.parse::<u32>() else {
                continue;
            };
            let status_path = entry.path().join("status");
            let Ok(status) = std::fs::read_to_string(status_path) else {
                continue;
            };
            if let Some(info) = parse_proc_status(pid, &status) {
                out.push(info);
            }
        }
        out.sort_by(|a, b| b.rss_kb.cmp(&a.rss_kb).then_with(|| a.pid.cmp(&b.pid)));
        Ok(out)
    }

    fn kill_process(&self, pid: u32) -> anyhow::Result<()> {
        let status = Command::new("kill")
            .args(["-TERM", &pid.to_string()])
            .status()
            .with_context(|| format!("failed to invoke kill for pid {pid}"))?;
        if !status.success() {
            bail!("`kill -TERM {pid}` exited with {status}");
        }
        Ok(())
    }
}

fn parse_proc_status(pid: u32, status: &str) -> Option<ProcessInfo> {
    let mut name = None;
    let mut state = '?';
    let mut rss_kb = 0_u64;
    let mut threads = 1_u32;

    for line in status.lines() {
        if let Some(rest) = line.strip_prefix("Name:") {
            name = Some(rest.trim().to_string());
        } else if let Some(rest) = line.strip_prefix("State:") {
            if let Some(ch) = rest.trim().chars().next() {
                state = ch;
            }
        } else if let Some(rest) = line.strip_prefix("VmRSS:") {
            if let Some(num) = rest.split_whitespace().next() {
                rss_kb = num.parse::<u64>().unwrap_or(0);
            }
        } else if let Some(rest) = line.strip_prefix("Threads:")
            && let Some(num) = rest.split_whitespace().next()
        {
            threads = num.parse::<u32>().unwrap_or(1);
        }
    }

    Some(ProcessInfo {
        pid,
        name: name?,
        state,
        rss_kb,
        threads,
    })
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum SysMonTarget {
    Refresh,
    ClearFilter,
    EndProcess,
    ProcessRow(usize),
}

#[derive(Debug, Clone)]
struct SysMonLayout {
    cpu_card: LogicalRect,
    mem_card: LogicalRect,
    toolbar: LogicalRect,
    filter_box: LogicalRect,
    btn_clear: LogicalRect,
    btn_refresh: LogicalRect,
    btn_kill: LogicalRect,
    proc_panel: LogicalRect,
    proc_rows: Vec<LogicalRect>,
    status_bar: LogicalRect,
}

/// KSysGuard mini system monitor implementing [`WindowApp`].
pub struct SysMonApp {
    manifest: ThemeManifest,
    renderer: VectorThemeRenderer,
    text_engine: TextEngine,
    reader: Box<dyn ProcReader>,
    prev_cpu: Option<CpuTimes>,
    cpu_history: VecDeque<f32>,
    mem_history: VecDeque<f32>,
    mem_stats: Option<MemoryStats>,
    processes: Vec<ProcessInfo>,
    filter: String,
    selected_pid: Option<u32>,
    status_message: String,
    tick_accum_ms: f32,
    logical_width: u32,
    logical_height: u32,
    scale_factor: f32,
    hovered: Option<SysMonTarget>,
    pressed: Option<SysMonTarget>,
}

impl SysMonApp {
    /// Creates a new [`SysMonApp`] using [`LinuxProcReader`].
    pub fn new(manifest: ThemeManifest) -> Self {
        Self::with_reader(manifest, Box::new(LinuxProcReader))
    }

    /// Creates a new [`SysMonApp`] with a custom [`ProcReader`] (ideal for tests).
    pub fn with_reader(manifest: ThemeManifest, reader: Box<dyn ProcReader>) -> Self {
        let renderer = VectorThemeRenderer::new(manifest.clone());
        let text_engine = TextEngine::from_manifest(&manifest);
        let mut app = Self {
            manifest,
            renderer,
            text_engine,
            reader,
            prev_cpu: None,
            cpu_history: VecDeque::with_capacity(SPARKLINE_CAPACITY),
            mem_history: VecDeque::with_capacity(SPARKLINE_CAPACITY),
            mem_stats: None,
            processes: Vec::new(),
            filter: String::new(),
            selected_pid: None,
            status_message: "System monitor ready".to_string(),
            tick_accum_ms: 0.0,
            logical_width: 780,
            logical_height: 540,
            scale_factor: 1.0,
            hovered: None,
            pressed: None,
        };
        let _ = app.refresh();
        app
    }

    /// Polls `/proc/stat`, `/proc/meminfo`, and process list, updating sparkline histories.
    pub fn refresh(&mut self) -> anyhow::Result<()> {
        if let Ok(stat_str) = self.reader.read_stat()
            && let Some(curr) = parse_proc_stat(&stat_str)
        {
            let usage = self
                .prev_cpu
                .as_ref()
                .map(|prev| compute_cpu_usage(prev, &curr))
                .unwrap_or(0.0);
            self.prev_cpu = Some(curr);
            push_sample(&mut self.cpu_history, usage);
        }

        if let Ok(mem_str) = self.reader.read_meminfo()
            && let Some(mem) = parse_proc_meminfo(&mem_str)
        {
            push_sample(&mut self.mem_history, mem.usage_ratio());
            self.mem_stats = Some(mem);
        }

        if let Ok(procs) = self.reader.list_processes() {
            self.processes = procs;
            if let Some(pid) = self.selected_pid
                && !self.processes.iter().any(|p| p.pid == pid)
            {
                self.selected_pid = None;
            }
        }

        self.status_message = format!(
            "CPU: {:.1}% | Mem: {:.1}% | Processes: {}",
            self.latest_cpu() * 100.0,
            self.latest_mem() * 100.0,
            self.filtered_processes().len()
        );
        Ok(())
    }

    /// Sets the process name/PID filter string.
    pub fn set_filter(&mut self, filter: impl Into<String>) {
        self.filter = filter.into();
    }

    /// Returns the current process filter string.
    pub fn filter(&self) -> &str {
        &self.filter
    }

    /// Returns processes matching the current filter.
    pub fn filtered_processes(&self) -> Vec<&ProcessInfo> {
        let needle = self.filter.trim().to_ascii_lowercase();
        self.processes
            .iter()
            .filter(|p| {
                needle.is_empty()
                    || p.name.to_ascii_lowercase().contains(&needle)
                    || p.pid.to_string().contains(&needle)
            })
            .collect()
    }

    /// Selects a process by PID.
    pub fn select_pid(&mut self, pid: Option<u32>) {
        self.selected_pid = pid;
    }

    /// Returns the currently selected PID.
    pub fn selected_pid(&self) -> Option<u32> {
        self.selected_pid
    }

    /// Sends `SIGTERM` to the currently selected process via [`ProcReader::kill_process`].
    pub fn kill_selected(&mut self) -> anyhow::Result<()> {
        let Some(pid) = self.selected_pid else {
            bail!("no process selected");
        };
        self.reader.kill_process(pid)?;
        self.status_message = format!("Sent SIGTERM to PID {pid}");
        self.processes.retain(|p| p.pid != pid);
        self.selected_pid = None;
        Ok(())
    }

    pub fn latest_cpu(&self) -> f32 {
        self.cpu_history.back().copied().unwrap_or(0.0)
    }

    pub fn latest_mem(&self) -> f32 {
        self.mem_history.back().copied().unwrap_or(0.0)
    }

    fn compute_layout(&self) -> SysMonLayout {
        let w = self.logical_width.max(480) as f32;
        let h = self.logical_height.max(360) as f32;
        let pad = self.manifest.metrics.padding.max(6.0);
        let title_h = self.manifest.metrics.titlebar_height.max(26.0);
        let status_h = 26.0;

        let top_y = title_h + pad;
        let spark_h = 110.0;
        let half_w = ((w - pad * 3.0) * 0.5).max(160.0);
        let cpu_card = LogicalRect::new(pad, top_y, half_w, spark_h);
        let mem_card = LogicalRect::new(pad * 2.0 + half_w, top_y, half_w, spark_h);

        let tool_y = top_y + spark_h + pad;
        let tool_h = 34.0;
        let toolbar = LogicalRect::new(pad, tool_y, w - pad * 2.0, tool_h);

        let btn_y = tool_y + 4.0;
        let btn_h = 26.0;
        let btn_kill_w = 104.0;
        let btn_refresh_w = 78.0;
        let btn_clear_w = 60.0;

        let btn_kill = LogicalRect::new(w - pad * 2.0 - btn_kill_w, btn_y, btn_kill_w, btn_h);
        let btn_refresh = LogicalRect::new(
            btn_kill.x - btn_refresh_w - 6.0,
            btn_y,
            btn_refresh_w,
            btn_h,
        );
        let btn_clear =
            LogicalRect::new(btn_refresh.x - btn_clear_w - 6.0, btn_y, btn_clear_w, btn_h);
        let filter_w = (btn_clear.x - (pad * 2.0) - 8.0).max(80.0);
        let filter_box = LogicalRect::new(pad * 2.0, btn_y, filter_w, btn_h);

        let proc_y = tool_y + tool_h + pad;
        let proc_h = (h - proc_y - status_h - pad).max(80.0);
        let proc_panel = LogicalRect::new(pad, proc_y, w - pad * 2.0, proc_h);

        let header_h = 26.0;
        let row_h = 22.0;
        let max_rows = ((proc_h - header_h - 4.0) / row_h).floor().max(0.0) as usize;
        let mut proc_rows = Vec::with_capacity(max_rows);
        for i in 0..max_rows {
            proc_rows.push(LogicalRect::new(
                proc_panel.x + 4.0,
                proc_panel.y + header_h + (i as f32) * row_h,
                (proc_panel.w - 8.0).max(40.0),
                row_h - 2.0,
            ));
        }

        let status_bar = LogicalRect::new(0.0, h - status_h, w, status_h);

        SysMonLayout {
            cpu_card,
            mem_card,
            toolbar,
            filter_box,
            btn_clear,
            btn_refresh,
            btn_kill,
            proc_panel,
            proc_rows,
            status_bar,
        }
    }

    fn hit_test(&self, x: f32, y: f32) -> Option<SysMonTarget> {
        let l = self.compute_layout();
        if l.btn_clear.contains(x, y) {
            return Some(SysMonTarget::ClearFilter);
        }
        if l.btn_refresh.contains(x, y) {
            return Some(SysMonTarget::Refresh);
        }
        if l.btn_kill.contains(x, y) {
            return Some(SysMonTarget::EndProcess);
        }
        for (idx, row) in l.proc_rows.iter().enumerate() {
            if row.contains(x, y) {
                return Some(SysMonTarget::ProcessRow(idx));
            }
        }
        None
    }

    fn activate_target(&mut self, target: SysMonTarget) {
        match target {
            SysMonTarget::Refresh => {
                let _ = self.refresh();
            }
            SysMonTarget::ClearFilter => {
                self.filter.clear();
            }
            SysMonTarget::EndProcess => {
                if let Err(err) = self.kill_selected() {
                    self.status_message = format!("Kill error: {err}");
                }
            }
            SysMonTarget::ProcessRow(idx) => {
                let pid = self.filtered_processes().get(idx).map(|p| p.pid);
                if let Some(pid) = pid {
                    self.selected_pid = Some(pid);
                    self.status_message = format!("Selected PID {pid}");
                }
            }
        }
    }
}

impl WindowApp for SysMonApp {
    fn title(&self) -> &str {
        "KSysGuard — System Monitor"
    }

    fn initial_size(&self) -> (u32, u32) {
        (self.logical_width, self.logical_height)
    }

    fn render(&mut self, ctx: &RenderContext) -> Result<Pixmap, ThemeError> {
        let scale = sanitize_scale(ctx.scale_factor);
        self.scale_factor = scale;
        self.logical_width = ((ctx.physical_width as f32) / scale).round().max(1.0) as u32;
        self.logical_height = ((ctx.physical_height as f32) / scale).round().max(1.0) as u32;

        let mut pixmap = Pixmap::new(ctx.physical_width.max(1), ctx.physical_height.max(1))
            .ok_or_else(|| ThemeError::Render("failed to allocate SysMonApp pixmap".to_string()))?;

        let colors = ThemeColors::from_manifest(&self.manifest)?;
        pixmap.fill(colors.surface);

        let title = self.title().to_string();
        draw_titlebar(
            &mut pixmap,
            &self.renderer,
            &mut self.text_engine,
            &self.manifest,
            ctx,
            &title,
            self.logical_width,
        )?;

        let layout = self.compute_layout();
        let pad = self.manifest.metrics.padding.max(6.0);
        let label_style = TextStyle::from_manifest(&self.manifest).with_size_multiplier(0.92);
        let mono_style = TextStyle::from_manifest(&self.manifest)
            .with_monospace(true)
            .with_size_multiplier(0.86);

        // CPU Sparkline Card
        draw_surface_rect(
            &mut pixmap,
            &self.renderer,
            ctx,
            SemanticSurface::Card,
            layout.cpu_card,
        )?;
        let cpu_title = format!("CPU Usage: {:.1}%", self.latest_cpu() * 100.0);
        draw_text_at(
            &mut pixmap,
            &mut self.text_engine,
            &cpu_title,
            &label_style,
            ctx.scale_factor,
            color_to_rgba(colors.text),
            ctx.scale_px(layout.cpu_card.x + pad).round() as i32,
            ctx.scale_px(layout.cpu_card.y + 6.0).round() as i32,
        );
        let cpu_plot = LogicalRect::new(
            layout.cpu_card.x + pad,
            layout.cpu_card.y + 28.0,
            (layout.cpu_card.w - pad * 2.0).max(20.0),
            (layout.cpu_card.h - 36.0).max(20.0),
        );
        draw_sparkline(
            &mut pixmap,
            ctx,
            cpu_plot,
            &self.cpu_history,
            colors.accent,
            colors.border,
        );

        // Memory Sparkline Card
        draw_surface_rect(
            &mut pixmap,
            &self.renderer,
            ctx,
            SemanticSurface::Card,
            layout.mem_card,
        )?;
        let mem_title = if let Some(m) = self.mem_stats {
            format!(
                "Memory: {:.1}% ({} / {} MiB)",
                m.usage_ratio() * 100.0,
                m.used_kb / 1024,
                m.total_kb / 1024
            )
        } else {
            format!("Memory: {:.1}%", self.latest_mem() * 100.0)
        };
        draw_text_at(
            &mut pixmap,
            &mut self.text_engine,
            &mem_title,
            &label_style,
            ctx.scale_factor,
            color_to_rgba(colors.text),
            ctx.scale_px(layout.mem_card.x + pad).round() as i32,
            ctx.scale_px(layout.mem_card.y + 6.0).round() as i32,
        );
        let mem_plot = LogicalRect::new(
            layout.mem_card.x + pad,
            layout.mem_card.y + 28.0,
            (layout.mem_card.w - pad * 2.0).max(20.0),
            (layout.mem_card.h - 36.0).max(20.0),
        );
        draw_sparkline(
            &mut pixmap,
            ctx,
            mem_plot,
            &self.mem_history,
            colors.status_success,
            colors.border,
        );

        // Toolbar
        draw_surface_rect(
            &mut pixmap,
            &self.renderer,
            ctx,
            SemanticSurface::Panel,
            layout.toolbar,
        )?;
        fill_logical_rect(&mut pixmap, ctx, layout.filter_box, colors.surface);
        stroke_logical_rect(&mut pixmap, ctx, layout.filter_box, colors.border, 1.0);
        let filter_display = if self.filter.is_empty() {
            "Filter processes (type to search)...".to_string()
        } else {
            format!("Filter: {}", self.filter)
        };
        let filter_rgba = if self.filter.is_empty() {
            color_to_rgba(colors.text_muted)
        } else {
            color_to_rgba(colors.text)
        };
        draw_text_at(
            &mut pixmap,
            &mut self.text_engine,
            &filter_display,
            &label_style,
            ctx.scale_factor,
            filter_rgba,
            ctx.scale_px(layout.filter_box.x + 6.0).round() as i32,
            ctx.scale_px(layout.filter_box.y + 5.0).round() as i32,
        );

        draw_button(
            &mut pixmap,
            &self.renderer,
            &mut self.text_engine,
            &self.manifest,
            ctx,
            layout.btn_clear,
            "Clear",
            false,
            self.hovered == Some(SysMonTarget::ClearFilter),
            self.pressed == Some(SysMonTarget::ClearFilter),
        )?;
        draw_button(
            &mut pixmap,
            &self.renderer,
            &mut self.text_engine,
            &self.manifest,
            ctx,
            layout.btn_refresh,
            "Refresh",
            false,
            self.hovered == Some(SysMonTarget::Refresh),
            self.pressed == Some(SysMonTarget::Refresh),
        )?;
        draw_button(
            &mut pixmap,
            &self.renderer,
            &mut self.text_engine,
            &self.manifest,
            ctx,
            layout.btn_kill,
            "End Process",
            self.selected_pid.is_some(),
            self.hovered == Some(SysMonTarget::EndProcess),
            self.pressed == Some(SysMonTarget::EndProcess),
        )?;

        // Process table
        draw_surface_rect(
            &mut pixmap,
            &self.renderer,
            ctx,
            SemanticSurface::Card,
            layout.proc_panel,
        )?;
        draw_text_at(
            &mut pixmap,
            &mut self.text_engine,
            "PID      NAME                     STATE   THREADS     RSS (KiB)",
            &mono_style,
            ctx.scale_factor,
            color_to_rgba(colors.text_muted),
            ctx.scale_px(layout.proc_panel.x + 8.0).round() as i32,
            ctx.scale_px(layout.proc_panel.y + 5.0).round() as i32,
        );

        let filtered: Vec<ProcessInfo> = self.filtered_processes().into_iter().cloned().collect();
        for (idx, row_rect) in layout.proc_rows.iter().enumerate() {
            let Some(proc_info) = filtered.get(idx) else {
                break;
            };
            let is_selected = self.selected_pid == Some(proc_info.pid);
            let is_hovered = self.hovered == Some(SysMonTarget::ProcessRow(idx));
            if is_selected {
                fill_logical_rect(&mut pixmap, ctx, *row_rect, colors.accent);
            } else if is_hovered {
                fill_logical_rect(&mut pixmap, ctx, *row_rect, colors.panel);
            }
            let row_text = format!(
                "{:<8} {:<24} {:<7} {:<11} {}",
                proc_info.pid,
                truncate_str(&proc_info.name, 22),
                proc_info.state,
                proc_info.threads,
                proc_info.rss_kb
            );
            let row_rgba = if is_selected {
                color_to_rgba(colors.text_on_accent)
            } else {
                color_to_rgba(colors.text)
            };
            draw_text_at(
                &mut pixmap,
                &mut self.text_engine,
                &row_text,
                &mono_style,
                ctx.scale_factor,
                row_rgba,
                ctx.scale_px(row_rect.x + 4.0).round() as i32,
                ctx.scale_px(row_rect.y + 3.0).round() as i32,
            );
        }

        // Status bar
        fill_logical_rect(&mut pixmap, ctx, layout.status_bar, colors.panel);
        stroke_logical_rect(&mut pixmap, ctx, layout.status_bar, colors.border, 1.0);
        let status_style = TextStyle::from_manifest(&self.manifest).with_size_multiplier(0.85);
        draw_text_at(
            &mut pixmap,
            &mut self.text_engine,
            &self.status_message,
            &status_style,
            ctx.scale_factor,
            color_to_rgba(colors.text_on_panel),
            ctx.scale_px(pad).round() as i32,
            ctx.scale_px(layout.status_bar.y + 6.0).round() as i32,
        );

        Ok(pixmap)
    }

    fn on_pointer_event(&mut self, event: WindowPointerEvent) -> bool {
        let x = event.x as f32;
        let y = event.y as f32;
        match event.kind {
            WindowPointerKind::Motion | WindowPointerKind::Enter => {
                let next = self.hit_test(x, y);
                if next != self.hovered {
                    self.hovered = next;
                    return true;
                }
                false
            }
            WindowPointerKind::Leave => {
                let changed = self.hovered.is_some() || self.pressed.is_some();
                self.hovered = None;
                self.pressed = None;
                changed
            }
            WindowPointerKind::Press {
                button: WindowPointerButton::Left,
            } => {
                self.pressed = self.hit_test(x, y);
                self.pressed.is_some()
            }
            WindowPointerKind::Release {
                button: WindowPointerButton::Left,
            } => {
                let rel = self.hit_test(x, y);
                let was_pressed = self.pressed.take();
                if let (Some(target), Some(r)) = (was_pressed, rel)
                    && target == r
                {
                    self.activate_target(target);
                    return true;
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
        // Backspace = 0xff08, Delete = 0xffff
        if event.keysym == 0xff08 {
            self.filter.pop();
            return true;
        }
        if event.keysym == 0xffff {
            let _ = self.kill_selected();
            return true;
        }
        if let Some(ref text) = event.utf8 {
            let mut changed = false;
            for ch in text.chars() {
                if !ch.is_control() {
                    self.filter.push(ch);
                    changed = true;
                }
            }
            return changed;
        }
        false
    }

    fn on_resize(&mut self, width: u32, height: u32, scale_factor: f32) {
        self.logical_width = width.max(1);
        self.logical_height = height.max(1);
        self.scale_factor = sanitize_scale(scale_factor);
    }

    fn tick(&mut self, dt_ms: f32) -> bool {
        self.tick_accum_ms += dt_ms.max(0.0);
        if self.tick_accum_ms >= 1000.0 {
            self.tick_accum_ms = 0.0;
            let _ = self.refresh();
            return true;
        }
        false
    }
}

fn push_sample(buf: &mut VecDeque<f32>, val: f32) {
    if buf.len() >= SPARKLINE_CAPACITY {
        buf.pop_front();
    }
    buf.push_back(val.clamp(0.0, 1.0));
}

fn truncate_str(s: &str, max_chars: usize) -> String {
    if s.chars().count() <= max_chars {
        s.to_string()
    } else {
        let mut out: String = s.chars().take(max_chars.saturating_sub(1)).collect();
        out.push('…');
        out
    }
}

fn draw_sparkline(
    pixmap: &mut Pixmap,
    ctx: &RenderContext,
    rect: LogicalRect,
    samples: &VecDeque<f32>,
    line_color: Color,
    grid_color: Color,
) {
    stroke_logical_rect(pixmap, ctx, rect, grid_color, 1.0);
    if samples.len() < 2 {
        return;
    }

    let x0 = ctx.scale_px(rect.x + 2.0);
    let y0 = ctx.scale_px(rect.y + 2.0);
    let w = ctx.scale_px((rect.w - 4.0).max(1.0));
    let h = ctx.scale_px((rect.h - 4.0).max(1.0));
    let count = samples.len();

    let mut line_pb = PathBuilder::new();
    let mut fill_pb = PathBuilder::new();

    for (i, &val) in samples.iter().enumerate() {
        let px = x0 + (i as f32 / (count - 1) as f32) * w;
        let py = y0 + (1.0 - val.clamp(0.0, 1.0)) * h;
        if i == 0 {
            line_pb.move_to(px, py);
            fill_pb.move_to(px, y0 + h);
            fill_pb.line_to(px, py);
        } else {
            line_pb.line_to(px, py);
            fill_pb.line_to(px, py);
        }
    }
    fill_pb.line_to(x0 + w, y0 + h);
    fill_pb.close();

    if let Some(fill_path) = fill_pb.finish() {
        let mut fill_paint = Paint::default();
        let fill_color = Color::from_rgba(
            line_color.red(),
            line_color.green(),
            line_color.blue(),
            0.22,
        )
        .unwrap_or(line_color);
        fill_paint.set_color(fill_color);
        fill_paint.anti_alias = true;
        pixmap.fill_path(
            &fill_path,
            &fill_paint,
            FillRule::Winding,
            Transform::identity(),
            None,
        );
    }

    if let Some(line_path) = line_pb.finish() {
        let mut stroke_paint = Paint::default();
        stroke_paint.set_color(line_color);
        stroke_paint.anti_alias = true;
        let stroke = Stroke {
            width: ctx.scale_px(1.8).max(1.0),
            ..Stroke::default()
        };
        pixmap.stroke_path(
            &line_path,
            &stroke_paint,
            &stroke,
            Transform::identity(),
            None,
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::{Arc, Mutex};
    use theme_engine::WindowHost;

    struct MockProcReader {
        stat_calls: Arc<Mutex<usize>>,
        killed_pids: Arc<Mutex<Vec<u32>>>,
    }

    impl ProcReader for MockProcReader {
        fn read_stat(&self) -> anyhow::Result<String> {
            let mut calls = self.stat_calls.lock().unwrap();
            *calls += 1;
            if *calls == 1 {
                Ok("cpu  100 0 50 850 0 0 0 0 0 0\n".to_string())
            } else {
                Ok("cpu  160 0 70 970 0 0 0 0 0 0\n".to_string())
            }
        }

        fn read_meminfo(&self) -> anyhow::Result<String> {
            Ok("MemTotal:       16384000 kB\nMemFree:         2048000 kB\nMemAvailable:    8192000 kB\n".to_string())
        }

        fn list_processes(&self) -> anyhow::Result<Vec<ProcessInfo>> {
            Ok(vec![
                ProcessInfo {
                    pid: 101,
                    name: "kwin_wayland".to_string(),
                    state: 'S',
                    rss_kb: 95000,
                    threads: 4,
                },
                ProcessInfo {
                    pid: 202,
                    name: "amarok".to_string(),
                    state: 'R',
                    rss_kb: 64000,
                    threads: 6,
                },
            ])
        }

        fn kill_process(&self, pid: u32) -> anyhow::Result<()> {
            self.killed_pids.lock().unwrap().push(pid);
            Ok(())
        }
    }

    #[test]
    fn parse_stat_and_meminfo_values() {
        let t1 = parse_proc_stat("cpu  100 0 50 850 0 0 0 0 0 0\n").unwrap();
        let t2 = parse_proc_stat("cpu  160 0 70 970 0 0 0 0 0 0\n").unwrap();
        let usage = compute_cpu_usage(&t1, &t2);
        // total delta = 200, idle delta = 120, active = 80 => 0.40
        assert!((usage - 0.40).abs() < 1e-4);

        let mem = parse_proc_meminfo("MemTotal: 1000 kB\nMemAvailable: 250 kB\n").unwrap();
        assert_eq!(mem.used_kb, 750);
        assert!((mem.usage_ratio() - 0.75).abs() < 1e-4);
    }

    #[test]
    fn sysmon_filter_kill_and_headless_render() {
        let killed = Arc::new(Mutex::new(Vec::new()));
        let reader = MockProcReader {
            stat_calls: Arc::new(Mutex::new(0)),
            killed_pids: Arc::clone(&killed),
        };
        let mut app = SysMonApp::with_reader(ThemeManifest::plastik_2026(), Box::new(reader));
        app.refresh().unwrap();
        assert!((app.latest_cpu() - 0.40).abs() < 1e-4);
        assert!((app.latest_mem() - 0.50).abs() < 1e-4);

        app.set_filter("amarok");
        let filtered = app.filtered_processes();
        assert_eq!(filtered.len(), 1);
        assert_eq!(filtered[0].pid, 202);

        app.select_pid(Some(202));
        app.kill_selected().unwrap();
        assert_eq!(*killed.lock().unwrap(), vec![202]);

        let pix_1x = WindowHost::render_once_headless(&mut app, 780, 540, 1.0).unwrap();
        assert_eq!((pix_1x.width(), pix_1x.height()), (780, 540));

        let pix_15x = WindowHost::render_once_headless(&mut app, 780, 540, 1.5).unwrap();
        assert_eq!((pix_15x.width(), pix_15x.height()), (1170, 810));
    }
}
