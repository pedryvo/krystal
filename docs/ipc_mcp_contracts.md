# `krystal` (Krystal) — IPC, D-Bus & MCP Contracts

> **Status:** Phases 0–17 Contract (`v0.1.0`)  
> **Rust Crate:** `crates/krystal-protocol` (`krystal-protocol`)  
> **Applies To:** `compositor`, `theme-engine`, `shell-kicker`, `app-files` (`krate`), `app-amarok` (`kadenza`, `krystal-audio`), `app-utils` (`krystal-apps`), `plugin-host`, `ai-hub`, `krystal-cli` (`krystal-control`, `krystal-displays`, `krystal-session`)

---

## 1. Transport & Envelope Conventions

### 1.1 JSON-RPC 2.0 (Unix Sockets & Stdio)

All local service-to-service and CLI-to-daemon calls use **JSON-RPC 2.0** (`krystal_protocol::ipc`), framed as newline-delimited JSON (NDJSON) over:

- **Service Unix domain sockets:** `$XDG_RUNTIME_DIR/krystal/<service>.sock` (`0o600` permissions)
  - `compositor.sock`, `events.sock` (NDJSON real-time `DesktopEvent` broadcast), `theme-engine.sock`, `shell-kicker.sock`, `app-files.sock`, `app-amarok.sock`, `plugin-host.sock`, `ai-hub.sock`
- **Plugin & MCP stdio:** `stdin` / `stdout` NDJSON (`plugin-host` <-> isolated plugins; `ai-hub` <-> MCP clients).

#### Request (`IpcRequest`)
```json
{
  "jsonrpc": "2.0",
  "id": 1,
  "method": "compositor.window.list",
  "params": { "workspace": 1 }
}
```

#### Notification (`IpcNotification`, no `id`)
```json
{
  "jsonrpc": "2.0",
  "method": "theme.reloaded",
  "params": {
    "theme_id": "frutiger-aero",
    "revision": 4,
    "source": "cli",
    "synced_targets": ["alacritty", "gtk4", "qt"]
  }
}
```

#### Response (`IpcResponse`)
```json
{
  "jsonrpc": "2.0",
  "id": 1,
  "result": { "windows": [] }
}
```

#### Standard & Domain Error Codes (`krystal_protocol::ipc::error_codes`)
| Code | Constant | Meaning |
| :--- | :--- | :--- |
| `-32700` | `PARSE_ERROR` | Invalid JSON payload |
| `-32600` | `INVALID_REQUEST` | Malformed JSON-RPC 2.0 envelope |
| `-32601` | `METHOD_NOT_FOUND` | Unknown method or tool name |
| `-32602` | `INVALID_PARAMS` | Schema validation failed |
| `-32603` | `INTERNAL_ERROR` | Unhandled internal failure |
| `-32001` | `CONFIRMATION_REQUIRED` | Destructive/batch action requires user diff confirmation |
| `-32002` | `NOT_FOUND` | Window, theme, path, track, or plugin not found |
| `-32003` | `PERMISSION_DENIED` | Invalid/expired confirmation token or disallowed capability |
| `-32004` | `PLUGIN_ISOLATION_ERROR` | Out-of-process plugin crashed, timed out, or violated sandbox |
| `-32005` | `THEME_ERROR` | Theme manifest invalid or external sync failed |

---

### 1.2 D-Bus (`zbus`) Session Bus Conventions

Services register on the user session bus (`zbus::Connection::session()`) using versioned interfaces:

| Service | Bus Name | Object Path | Interface |
| :--- | :--- | :--- | :--- |
| `compositor` | `org.krystal.Compositor` | `/org/krystal/Compositor` | `org.krystal.Compositor1` |
| `theme-engine` | `org.krystal.ThemeEngine` | `/org/krystal/ThemeEngine` | `org.krystal.ThemeEngine1` |
| `shell-kicker` | `org.krystal.ShellKicker` | `/org/krystal/ShellKicker` | `org.krystal.ShellKicker1` |
| `app-files` | `org.krystal.Files` | `/org/krystal/Files` | `org.krystal.Files1` |
| `app-amarok` | `org.krystal.Amarok` | `/org/krystal/Amarok` | `org.krystal.Amarok1` |
| `plugin-host` | `org.krystal.PluginHost` | `/org/krystal/PluginHost` | `org.krystal.PluginHost1` |
| `ai-hub` | `org.krystal.AiHub` | `/org/krystal/AiHub` | `org.krystal.AiHub1` |

D-Bus signal payloads mirror the typed structs in `krystal_protocol::dbus`.

---

### 1.3 MCP (Model Context Protocol) Conventions

`ai-hub` aggregates all desktop tools via `tools/list` (`ToolsListResponse`) and dispatches `tools/call` (`ToolCall` -> `ToolResult`) to the owning service.

- **Tool naming:** `<service>.<resource>.<action>` using `snake_case` (e.g., `compositor.window.focus`, `app_files.batch.propose`).
- **Safety (`AGENTS.md` Rule #4):** Any destructive or batch filesystem tool sets `annotations.requiresConfirmation = true` and `annotations.destructiveHint = true`. Executing a batch change without a valid `confirmation_token` issued by the `app-files` visual diff modal returns `-32001` (`CONFIRMATION_REQUIRED`).

---

## 2. Service Contracts

---

### 2.1 `compositor`

Manages Wayland/Xwayland windows, workspaces, tiling, screenshots, and Dual Kawase Blur.

#### JSON-RPC Methods
| Method | Params | Result |
| :--- | :--- | :--- |
| `compositor.window.list` | `{ "workspace"?: u32 }` | `{ "windows": WindowInfo[] }` |
| `compositor.window.focus` | `{ "window_id": u64 }` | `{ "focused": bool, "window_id": u64 }` |
| `compositor.window.close` | `{ "window_id": u64 }` | `{ "closed": bool, "window_id": u64 }` |
| `compositor.window.tile` | `{ "window_id": u64, "direction": TileDirection }` | `{ "tiled": bool, "window": WindowInfo }` |
| `compositor.workspace.switch` | `{ "workspace": u32, "output"?: string }` | `{ "previous": u32, "current": u32, "animation": string }` |
| `compositor.desktop.animation` | `{ "animation"?: "slide_horizontal" \| "cube_rotate" \| "cross_fade" \| "zoom_out_in" \| "instant" }` | `{ "animation": string, "label": string }` |
| `compositor.effects.set` | `{ "effect"?: "none" \| "wobbly" \| "jelly_bounce" \| "magic_lamp" \| "burn_dissolve" \| "zoom_fade", "preset"?: "subtle" \| "classic_compiz" \| "super_jelly" \| "custom", "stiffness"?: f32, "friction"?: f32, "max_offset_px"?: f32 }` | `{ "effect": string, "label": string, "enabled": bool, "preset": string, "preset_label": string, "stiffness": f32, "friction": f32, "max_offset_px": f32 }` |
| `compositor.dispatch` | `{ "action": string, "args"?: string[] }` | `{ "dispatched": bool, "action": string, ... }` |
| `compositor.screenshot.capture` | `{ "mode": ScreenshotMode, "output_path"?: string, "copy_to_clipboard"?: bool }` | `{ "path": string, "width": u32, "height": u32 }` |
| `compositor.blur.set` | `{ "enabled": bool, "strength"?: u32, "passes"?: u32 }` | `{ "enabled": bool, "strength": u32, "passes": u32 }` |
| `compositor.output.configure` | `{ "name": string, "width": i32, "height": i32, "refresh_mhz": i32, "logical_x": i32, "logical_y": i32, "scale_factor": f64, "transform"?: string, "vrr_enabled"?: bool, "primary"?: bool, "mirror_of"?: string }` | `{ "configured": bool, "name": string, "logical_x": i32, "logical_y": i32, "scale_factor": f64, "vrr_enabled": bool, "primary": bool, "mirror_of": string? }` |

#### D-Bus (`org.krystal.Compositor1`)
- **Methods:** `ListWindows() -> s` (JSON `WindowInfo[]`), `FocusWindow(t window_id) -> b`, `CloseWindow(t window_id) -> b`, `TileWindow(t window_id, s direction) -> b`, `SwitchWorkspace(u workspace, s output) -> b`, `SetDesktopAnimation(s animation) -> s` (mirrors `compositor.desktop.animation`), `SetEffects(s payload_json) -> s` (mirrors `compositor.effects.set`), `Dispatch(s action, as args) -> s` (mirrors `compositor.dispatch`), `ConfigureOutput(s payload_json) -> s` (mirrors `compositor.output.configure`), `CaptureScreenshot(s mode, s output_path, b copy_to_clipboard) -> s`, `SetBlur(b enabled, u strength, u passes) -> b`.
- **Signals:**
  - `WindowEvent(s payload_json)` -> `WindowEventSignal` (`event`: `opened | closed | focused | moved | workspace_changed`, `window_id`, `app_id`, `title`, `workspace`)
  - `WorkspaceChanged(s payload_json)` -> `WorkspaceChangedSignal` (`previous`, `current`, `output`)

#### MCP Tool Schemas
1. **`compositor.window.list`** (`readOnlyHint: true`)
   ```json
   {
     "name": "compositor.window.list",
     "description": "List open Wayland/Xwayland windows with geometry, workspace, and scale_factor.",
     "inputSchema": {
       "type": "object",
       "properties": {
         "workspace": { "type": "integer", "minimum": 1 }
       }
     },
     "annotations": { "readOnlyHint": true, "idempotentHint": true }
   }
   ```
2. **`compositor.window.focus`**
   ```json
   {
     "name": "compositor.window.focus",
     "description": "Focus a window by its compositor window_id.",
     "inputSchema": {
       "type": "object",
       "required": ["window_id"],
       "properties": {
         "window_id": { "type": "integer", "minimum": 1 }
       }
     }
   }
   ```
3. **`compositor.window.close`** (`destructiveHint: true`)
   ```json
   {
     "name": "compositor.window.close",
     "description": "Request graceful close of a window by window_id.",
     "inputSchema": {
       "type": "object",
       "required": ["window_id"],
       "properties": {
         "window_id": { "type": "integer", "minimum": 1 }
       }
     },
     "annotations": { "destructiveHint": true }
   }
   ```
4. **`compositor.window.tile`**
   ```json
   {
     "name": "compositor.window.tile",
     "description": "Tile or snap a window using hybrid tiling directions.",
     "inputSchema": {
       "type": "object",
       "required": ["window_id", "direction"],
       "properties": {
         "window_id": { "type": "integer", "minimum": 1 },
         "direction": { "type": "string", "enum": ["left", "right", "up", "down", "grid", "master_stack"] }
       }
     }
   }
   ```
5. **`compositor.workspace.switch`**
   ```json
   {
     "name": "compositor.workspace.switch",
     "description": "Switch the active virtual workspace.",
     "inputSchema": {
       "type": "object",
       "required": ["workspace"],
       "properties": {
         "workspace": { "type": "integer", "minimum": 1 },
         "output": { "type": "string" }
       }
     }
   }
   ```
6. **`compositor.screenshot.capture`**
   ```json
   {
     "name": "compositor.screenshot.capture",
     "description": "Capture a screenshot (full, output, window, or area) and optionally copy to clipboard.",
     "inputSchema": {
       "type": "object",
       "required": ["mode"],
       "properties": {
         "mode": { "type": "string", "enum": ["full", "output", "window", "area"] },
         "output_path": { "type": "string" },
         "copy_to_clipboard": { "type": "boolean", "default": true }
       }
     }
   }
   ```
7. **`compositor.blur.set`**
   ```json
   {
     "name": "compositor.blur.set",
     "description": "Configure Dual Kawase Blur parameters on translucent surfaces.",
     "inputSchema": {
       "type": "object",
       "required": ["enabled"],
       "properties": {
         "enabled": { "type": "boolean" },
         "strength": { "type": "integer", "minimum": 1, "maximum": 16 },
         "passes": { "type": "integer", "minimum": 1, "maximum": 8 }
       }
     }
   }
   ```
8. **`compositor.desktop.animation`**
   ```json
   {
     "name": "compositor.desktop.animation",
     "description": "Get or set the virtual desktop switch animation style.",
     "inputSchema": {
       "type": "object",
       "properties": {
         "animation": {
           "type": "string",
           "enum": ["slide_horizontal", "cube_rotate", "cross_fade", "zoom_out_in", "instant"]
         }
       }
     }
   }
   ```
9. **`compositor.effects.set`**
   ```json
   {
     "name": "compositor.effects.set",
     "description": "Configure Compiz-style wobbly windows, spring physics presets, and open/close/minimize effects.",
     "inputSchema": {
       "type": "object",
       "properties": {
         "effect": {
           "type": "string",
           "enum": ["none", "wobbly", "jelly_bounce", "magic_lamp", "burn_dissolve", "zoom_fade"]
         },
         "preset": {
           "type": "string",
           "enum": ["subtle", "classic_compiz", "super_jelly", "custom"]
         },
         "stiffness": { "type": "number" },
         "friction": { "type": "number" },
         "max_offset_px": { "type": "number" }
       }
     }
   }
   ```
10. **`compositor.dispatch`**
    ```json
    {
      "name": "compositor.dispatch",
      "description": "Dispatch a compositor keybinding action dynamically (e.g. toggle_scratchpad, switcher_next, power_user_menu).",
      "inputSchema": {
        "type": "object",
        "required": ["action"],
        "properties": {
          "action": { "type": "string" },
          "args": { "type": "array", "items": { "type": "string" } }
        }
      }
    }
    ```
11. **`compositor.output.configure`**
    ```json
    {
      "name": "compositor.output.configure",
      "description": "Configure monitor resolution, refresh rate, logical position, HiDPI scale factor, rotation, VRR, primary flag, or mirroring.",
      "inputSchema": {
        "type": "object",
        "required": ["name", "width", "height", "refresh_mhz", "logical_x", "logical_y", "scale_factor"],
        "properties": {
          "name": { "type": "string" },
          "width": { "type": "integer", "minimum": 1 },
          "height": { "type": "integer", "minimum": 1 },
          "refresh_mhz": { "type": "integer", "minimum": 1 },
          "logical_x": { "type": "integer" },
          "logical_y": { "type": "integer" },
          "scale_factor": { "type": "number", "minimum": 0.5, "maximum": 4.0 },
          "transform": { "type": "string" },
          "vrr_enabled": { "type": "boolean" },
          "primary": { "type": "boolean" },
          "mirror_of": { "type": "string" }
        }
      }
    }
    ```

---

### 2.2 `theme-engine`

Single source of truth for design tokens (`plastik`, `liquid-glass`, `aqua-fruit-2000`, `frutiger-aero`), live hot-reload, and external app config generation.

#### JSON-RPC Methods
| Method | Params | Result |
| :--- | :--- | :--- |
| `theme.get` | `{}` | `{ "theme_id": string, "revision": u64, "available": string[], "manifest": object }` |
| `theme.set` | `{ "theme_id": string, "sync_external"?: bool }` | `{ "theme_id": string, "revision": u64, "synced_targets": string[] }` |
| `theme.external_sync.generate` | `{ "theme_id"?: string, "targets": ExternalSyncTarget[] }` | `{ "generated_files": string[], "targets": string[] }` |

#### D-Bus (`org.krystal.ThemeEngine1`)
- **Methods:** `GetTheme() -> s`, `SetTheme(s theme_id, b sync_external) -> t` (returns new revision), `GenerateExternalSync(s theme_id, as targets) -> as`.
- **Signals:**
  - `ThemeReloaded(s payload_json)` -> `ThemeReloadedSignal` (`theme_id`, `revision`, `source`, `synced_targets`)

#### MCP Tool Schemas
1. **`theme_engine.theme.get`** (`readOnlyHint: true`)
   ```json
   {
     "name": "theme_engine.theme.get",
     "description": "Get the currently active theme ID, revision, and available presets.",
     "inputSchema": { "type": "object", "properties": {} },
     "annotations": { "readOnlyHint": true, "idempotentHint": true }
   }
   ```
2. **`theme_engine.theme.set`**
   ```json
   {
     "name": "theme_engine.theme.set",
     "description": "Switch the active desktop theme and broadcast hot-reload to compositor, shell, and apps.",
     "inputSchema": {
       "type": "object",
       "required": ["theme_id"],
       "properties": {
         "theme_id": { "type": "string" },
         "sync_external": { "type": "boolean", "default": true }
       }
     }
   }
   ```
3. **`theme_engine.external_sync.generate`**
   ```json
   {
     "name": "theme_engine.external_sync.generate",
     "description": "Generate external theme configs for terminals (Alacritty/Ghostty/Foot), GTK 3/4, Qt, and wallpaper.",
     "inputSchema": {
       "type": "object",
       "required": ["targets"],
       "properties": {
         "theme_id": { "type": "string" },
         "targets": {
           "type": "array",
           "items": { "type": "string", "enum": ["alacritty", "ghostty", "foot", "gtk3", "gtk4", "qt", "wallpaper"] }
         }
       }
     }
   }
   ```

---

### 2.3 `shell-kicker`

Manages the bottom `wlr-layer-shell` panel, K-Menu, Power User menu, SNI system tray, and desktop notifications.

#### JSON-RPC Methods
| Method | Params | Result |
| :--- | :--- | :--- |
| `kicker.kmenu.show` | `{ "filter"?: string, "toggle"?: bool }` | `{ "visible": bool }` |
| `kicker.power_menu.show` | `{ "toggle"?: bool }` | `{ "visible": bool }` |
| `kicker.tray.status` | `{}` | `{ "items": [{ "item_id": string, "status": TrayStatus, "title"?: string }] }` |
| `kicker.notification.send` | `{ "app_name": string, "summary": string, "body"?: string, "urgency"?: NotificationUrgency, "timeout_ms"?: u32 }` | `{ "id": u64 }` |

#### D-Bus (`org.krystal.ShellKicker1`)
- **Methods:** `ShowKMenu(s filter, b toggle) -> b`, `ShowPowerMenu(b toggle) -> b`, `GetTrayStatus() -> s`, `SendNotification(s app_name, s summary, s body, s urgency, u timeout_ms) -> t`.
- **Signals:**
  - `NotificationPosted(s payload_json)` -> `NotificationSignal` (`id`, `app_name`, `summary`, `body`, `urgency`, `timeout_ms`)
  - `TrayStatusChanged(s payload_json)` -> `TrayStatusChangedSignal` (`item_id`, `status`, `title`)

#### MCP Tool Schemas
1. **`shell_kicker.kmenu.show`**
   ```json
   {
     "name": "shell_kicker.kmenu.show",
     "description": "Open or toggle the classic K-Menu launcher, optionally pre-filtering entries.",
     "inputSchema": {
       "type": "object",
       "properties": {
         "filter": { "type": "string" },
         "toggle": { "type": "boolean", "default": false }
       }
     }
   }
   ```
2. **`shell_kicker.power_menu.show`**
   ```json
   {
     "name": "shell_kicker.power_menu.show",
     "description": "Open or toggle the Power User menu (lock, logout, reboot, shutdown, snapshots).",
     "inputSchema": {
       "type": "object",
       "properties": {
         "toggle": { "type": "boolean", "default": false }
       }
     }
   }
   ```
3. **`shell_kicker.tray.status`** (`readOnlyHint: true`)
   ```json
   {
     "name": "shell_kicker.tray.status",
     "description": "Inspect StatusNotifierItem (SNI) system tray items and their current status.",
     "inputSchema": { "type": "object", "properties": {} },
     "annotations": { "readOnlyHint": true, "idempotentHint": true }
   }
   ```
4. **`shell_kicker.notification.send`**
   ```json
   {
     "name": "shell_kicker.notification.send",
     "description": "Display a themed desktop notification.",
     "inputSchema": {
       "type": "object",
       "required": ["app_name", "summary"],
       "properties": {
         "app_name": { "type": "string" },
         "summary": { "type": "string" },
         "body": { "type": "string", "default": "" },
         "urgency": { "type": "string", "enum": ["low", "normal", "critical"], "default": "normal" },
         "timeout_ms": { "type": "integer", "minimum": 0 }
       }
     }
   }
   ```

---

### 2.4 `app-files`

Konqueror File Manager mode. Enforces `AGENTS.md` Rule #4: all batch/destructive AI operations must go through `files.batch.propose` -> visual diff modal -> explicit user confirmation -> `files.batch.apply`.

#### JSON-RPC Methods
| Method | Params | Result |
| :--- | :--- | :--- |
| `files.dir.list` | `{ "path": string, "include_hidden"?: bool }` | `{ "path": string, "entries": FileEntry[] }` |
| `files.path.open` | `{ "path": string, "new_tab"?: bool }` | `{ "opened": bool, "path": string }` |
| `files.batch.propose` | `{ "root_path": string, "summary": string, "operations": FileDiffOp[] }` | `BatchProposal` (`requires_confirmation: true`, `confirmation_token: null`) |
| `files.batch.apply` | `{ "proposal_id": string, "confirmation_token": string }` | `{ "applied": bool, "operations_completed": usize }` |

#### D-Bus (`org.krystal.Files1`)
- **Methods:** `ListDir(s path, b include_hidden) -> s`, `OpenPath(s path, b new_tab) -> b`, `ProposeBatch(s root_path, s summary, s operations_json) -> s`, `ApplyBatch(s proposal_id, s confirmation_token) -> s`.
- **Signals:**
  - `BatchProposalCreated(s payload_json)` -> `BatchProposalSignal` (`proposal_id`, `summary`, `operations`, `requires_confirmation`, `expires_at_epoch_ms`)

#### MCP Tool Schemas
1. **`app_files.dir.list`** (`readOnlyHint: true`)
   ```json
   {
     "name": "app_files.dir.list",
     "description": "List files and directories at the given path.",
     "inputSchema": {
       "type": "object",
       "required": ["path"],
       "properties": {
         "path": { "type": "string" },
         "include_hidden": { "type": "boolean", "default": false }
       }
     },
     "annotations": { "readOnlyHint": true, "idempotentHint": true }
   }
   ```
2. **`app_files.path.open`**
   ```json
   {
     "name": "app_files.path.open",
     "description": "Open a directory or file in app-files (new tab optional).",
     "inputSchema": {
       "type": "object",
       "required": ["path"],
       "properties": {
         "path": { "type": "string" },
         "new_tab": { "type": "boolean", "default": false }
       }
     }
   }
   ```
3. **`app_files.batch.propose`** (`requiresConfirmation: true`, `destructiveHint: true`)
   ```json
   {
     "name": "app_files.batch.propose",
     "description": "Propose a batch rename, move, mkdir, or delete plan and open the mandatory visual diff confirmation modal.",
     "inputSchema": {
       "type": "object",
       "required": ["root_path", "summary", "operations"],
       "properties": {
         "root_path": { "type": "string" },
         "summary": { "type": "string" },
         "operations": {
           "type": "array",
           "items": {
             "type": "object",
             "required": ["op"],
             "properties": {
               "op": { "type": "string", "enum": ["rename", "move", "delete", "create_dir"] },
               "from": { "type": "string" },
               "to": { "type": "string" },
               "path": { "type": "string" }
             }
           }
         }
       }
     },
     "annotations": {
       "destructiveHint": true,
       "requiresConfirmation": true
     }
   }
   ```
4. **`app_files.batch.apply`** (`requiresConfirmation: true`, `destructiveHint: true`)
   ```json
   {
     "name": "app_files.batch.apply",
     "description": "Execute a previously proposed batch operation using a user-approved confirmation_token.",
     "inputSchema": {
       "type": "object",
       "required": ["proposal_id", "confirmation_token"],
       "properties": {
         "proposal_id": { "type": "string" },
         "confirmation_token": { "type": "string" }
       }
     },
     "annotations": {
       "destructiveHint": true,
       "requiresConfirmation": true
     }
   }
   ```

---

### 2.5 `app-amarok`

Amarok 1.4-inspired music player with SQLite collection, `lofty` metadata, `rodio` playback, and MPRIS2 compatibility.

#### JSON-RPC Methods
| Method | Params | Result |
| :--- | :--- | :--- |
| `amarok.playback.play` | `{ "track_id"?: string }` | `{ "state": PlaybackState, "track"?: TrackInfo }` |
| `amarok.playback.pause` | `{}` | `{ "state": PlaybackState }` |
| `amarok.playback.next` | `{}` | `{ "state": PlaybackState, "track"?: TrackInfo }` |
| `amarok.playback.seek` | `{ "position_ms": u64 }` | `{ "position_ms": u64 }` |
| `amarok.library.search` | `{ "query": string, "limit"?: u32 }` | `{ "tracks": TrackInfo[] }` |
| `amarok.playlist.queue_mood` | `{ "mood": string, "max_tracks"?: u32, "replace_queue"?: bool }` | `{ "queued_count": usize, "tracks": TrackInfo[] }` |

#### D-Bus (`org.krystal.Amarok1` + `org.mpris.MediaPlayer2.Player`)
- **Methods:** `Play(s track_id) -> b`, `Pause() -> b`, `Next() -> b`, `Seek(t position_ms) -> b`, `SearchLibrary(s query, u limit) -> s`, `QueueMoodPlaylist(s mood, u max_tracks, b replace_queue) -> s`.
- **Signals:**
  - `PlaybackStateChanged(s payload_json)` -> `PlaybackStateChangedSignal` (`state`, `track_id`, `title`, `artist`, `position_ms`, `duration_ms`)

#### MCP Tool Schemas
1. **`app_amarok.playback.control`**
   ```json
   {
     "name": "app_amarok.playback.control",
     "description": "Control music playback: play, pause, next, or seek to position_ms.",
     "inputSchema": {
       "type": "object",
       "required": ["action"],
       "properties": {
         "action": { "type": "string", "enum": ["play", "pause", "next", "seek"] },
         "track_id": { "type": "string" },
         "position_ms": { "type": "integer", "minimum": 0 }
       }
     }
   }
   ```
2. **`app_amarok.library.search`** (`readOnlyHint: true`)
   ```json
   {
     "name": "app_amarok.library.search",
     "description": "Search the local Amarok SQLite music library by title, artist, album, or genre.",
     "inputSchema": {
       "type": "object",
       "required": ["query"],
       "properties": {
         "query": { "type": "string" },
         "limit": { "type": "integer", "minimum": 1, "maximum": 200, "default": 25 }
       }
     },
     "annotations": { "readOnlyHint": true, "idempotentHint": true }
   }
   ```
3. **`app_amarok.playlist.queue_mood`**
   ```json
   {
     "name": "app_amarok.playlist.queue_mood",
     "description": "Generate and queue a mood-based playlist from the local collection.",
     "inputSchema": {
       "type": "object",
       "required": ["mood"],
       "properties": {
         "mood": { "type": "string" },
         "max_tracks": { "type": "integer", "minimum": 1, "maximum": 100, "default": 20 },
         "replace_queue": { "type": "boolean", "default": false }
       }
     }
   }
   ```

---

### 2.6 `plugin-host`

Loads declarative `plugin.toml` manifests and runs crash-isolated plugins over JSON-RPC stdio (or WASM / D-Bus).

#### JSON-RPC Methods
| Method | Params | Result |
| :--- | :--- | :--- |
| `plugin.list` | `{ "slot"?: PluginSlot }` | `{ "plugins": PluginInfo[] }` |
| `plugin.install` | `{ "source": string, "enable"?: bool }` | `{ "plugin": PluginInfo }` |
| `plugin.enable` | `{ "plugin_id": string }` | `{ "plugin": PluginInfo }` |
| `plugin.disable` | `{ "plugin_id": string }` | `{ "plugin": PluginInfo }` |
| `plugin.slot.invoke` | `{ "plugin_id": string, "slot": PluginSlot, "action": string, "payload"?: object }` | `{ "plugin_id": string, "output": any }` |

#### D-Bus (`org.krystal.PluginHost1`)
- **Methods:** `ListPlugins(s slot) -> s`, `InstallPlugin(s source, b enable) -> s`, `EnablePlugin(s plugin_id) -> b`, `DisablePlugin(s plugin_id) -> b`, `InvokeSlot(s plugin_id, s slot, s action, s payload_json) -> s`.
- **Signals:**
  - `PluginStateChanged(s payload_json)` -> `PluginStateChangedSignal` (`plugin_id`, `slot`, `enabled`, `status`)

#### MCP Tool Schemas
1. **`plugin_host.plugin.list`** (`readOnlyHint: true`)
   ```json
   {
     "name": "plugin_host.plugin.list",
     "description": "List installed plugins and their runtime status, optionally filtered by slot.",
     "inputSchema": {
       "type": "object",
       "properties": {
         "slot": { "type": "string", "enum": ["kicker-applet", "krunner-provider", "files-action", "amarok-panel"] }
       }
     },
     "annotations": { "readOnlyHint": true, "idempotentHint": true }
   }
   ```
2. **`plugin_host.plugin.install`**
   ```json
   {
     "name": "plugin_host.plugin.install",
     "description": "Install and validate a declarative plugin.toml package from a local path or repository.",
     "inputSchema": {
       "type": "object",
       "required": ["source"],
       "properties": {
         "source": { "type": "string" },
         "enable": { "type": "boolean", "default": true }
       }
     }
   }
   ```
3. **`plugin_host.plugin.set_enabled`**
   ```json
   {
     "name": "plugin_host.plugin.set_enabled",
     "description": "Enable or disable an installed plugin by plugin_id.",
     "inputSchema": {
       "type": "object",
       "required": ["plugin_id", "enabled"],
       "properties": {
         "plugin_id": { "type": "string" },
         "enabled": { "type": "boolean" }
       }
     }
   }
   ```
4. **`plugin_host.slot.invoke`**
   ```json
   {
     "name": "plugin_host.slot.invoke",
     "description": "Invoke an action on an isolated plugin bound to a specific extension slot.",
     "inputSchema": {
       "type": "object",
       "required": ["plugin_id", "slot", "action"],
       "properties": {
         "plugin_id": { "type": "string" },
         "slot": { "type": "string", "enum": ["kicker-applet", "krunner-provider", "files-action", "amarok-panel"] },
         "action": { "type": "string" },
         "payload": { "type": "object" }
       }
     }
   }
   ```

---

### 2.7 `ai-hub`

Central MCP server (`ai-hub.sock` + stdio NDJSON), pluggable LLM provider router (`claude_code`, `gemini`, `cursor`, `ollama`), and `ThemeTomlAssistant`.

#### MCP Tool Schemas
1. **`ai_hub.theme.generate`** (`readOnlyHint: true`)
   ```json
   {
     "name": "ai_hub.theme.generate",
     "description": "Generate a validated theme-engine ThemeManifest .toml from a natural-language mood/color description.",
     "inputSchema": {
       "type": "object",
       "required": ["description"],
       "properties": {
         "description": { "type": "string" }
       }
     },
     "annotations": { "readOnlyHint": true, "idempotentHint": true }
   }
   ```
2. **`ai_hub.provider.complete`**
   ```json
   {
     "name": "ai_hub.provider.complete",
     "description": "Route a prompt to a configured LLM provider (claude_code, gemini, cursor, ollama).",
     "inputSchema": {
       "type": "object",
       "required": ["prompt"],
       "properties": {
         "prompt": { "type": "string" },
         "provider": { "type": "string", "enum": ["claude_code", "gemini", "cursor", "ollama", "mock"] },
         "system": { "type": "string" },
         "model": { "type": "string" }
       }
     }
   }
   ```
