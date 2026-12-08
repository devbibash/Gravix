# M4 Accessibility Spike: `egui` / `eframe` (+ `AccessKit`)

## Objective
Evaluate `eframe` / `egui` 0.31 across **screen readers**, **keyboard-only navigation**, **high contrast**, and **right-to-left (RTL)** layout on Windows, macOS, and Linux before committing to the desktop GUI implementation.

## Findings

| Criterion | Windows (UIA / Narrator & NVDA) | macOS (VoiceOver) | Linux (AT-SPI / Orca) | Notes & Mitigations |
| :--- | :--- | :--- | :--- | :--- |
| **Screen reader (`AccessKit`)** | Works for standard widgets via `accesskit_winit` UIA bridge. | Works for standard widgets via `accesskit_winit` NSAccessibility bridge. | Works via AT-SPI2 bridge when `accesskit` feature is enabled. | Custom-painted widgets (network cards, segmented progress bar, chunk map) require explicit `Response::widget_info(...)` with role, label, and live numeric value. |
| **Keyboard-only navigation** | Tab / Shift+Tab, Enter, Space, Escape work natively. | Same. | Same. | List row selection (`Up`/`Down`), `Ctrl+N` (Add link), `Space` (Pause/Resume), `Delete` (Remove), and `Enter` (Open progress window) are wired explicitly in `app-ui`. |
| **High contrast** | Not auto-mirrored from OS high-contrast theme. | Not auto-mirrored from OS Increase Contrast. | Not auto-mirrored from GTK high-contrast. | Provided as an explicit built-in **High contrast** theme alongside Light and Dark with WCAG AAA (>= 7:1) contrast and 2 px focus outlines. |
| **Right-to-left (RTL)** | `Layout::right_to_left` mirrors panels, toolbars, cards, and rows. | Same. | Same. | Complex bidirectional (BiDi) text cursor editing inside `TextEdit` is limited in `epaint`. Acceptable for URL/path inputs (which are LTR); noted for future Arabic/Hebrew localization. |

## Licensing Check
- `eframe` / `egui` / `accesskit`: **MIT OR Apache-2.0** (100% compliant with Gravix's permissive-only license policy).
- **Fallback evaluation (Slint)**: Slint offers stronger native BiDi text shaping, but is dual-licensed under **GPLv3 or commercial royalty-free**, which conflicts with the strict MIT/Apache-2.0/BSD requirement unless an explicit license exception is approved.

## Decision
Proceed with **`egui` / `eframe`** (with `accesskit` enabled), explicit `WidgetInfo` annotations on all custom widgets, built-in **Light / Dark / High contrast** themes, full keyboard shortcuts, and `LTR / RTL` layout mirroring. Revisit only if full Arabic/Hebrew BiDi text editing becomes a release blocker.
