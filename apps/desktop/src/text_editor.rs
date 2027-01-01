//! A small GPUI text editor adapted from the Zed GPUI 0.3.0
//! `examples/view_example/example_editor.rs` (Apache-2.0).
//!
//! Changes for Desktop Rust: configurable placeholder and single-line mode,
//! clipboard copy/cut/paste, selection with Shift + arrows and Shift + click,
//! double-click word and triple-click line selection, mouse caret placement,
//! per-line Home/End, Ctrl/Cmd+Home/End document navigation, Up/Down caret
//! movement, undo/redo history, and no newline insertion for the repository
//! path. The focus, cursor, grapheme deletion, and platform input/IME bridge
//! are kept from the upstream example.

use std::cell::RefCell;
use std::ops::Range;
use std::rc::Rc;
use std::time::Duration;

use gpui::{
    App, Bounds, ClipboardItem, Context, ElementInputHandler, Entity, EntityInputHandler,
    FocusHandle, Focusable, InteractiveElement, KeyBinding, LayoutId, MouseButton, MouseDownEvent,
    MouseMoveEvent, MouseUpEvent, PaintQuad, Pixels, Point, ScrollHandle, ShapedLine, SharedString,
    Style, Subscription, Task, TextRun, UTF16Selection, Window, actions, fill, hsla, point,
    prelude::*, px, relative, rgba, size,
};
use unicode_segmentation::UnicodeSegmentation;

use crate::{Backspace, Delete, End, Home, Left, Paste, Right};

actions!(
    text_editor,
    [
        Up,
        Down,
        SelectLeft,
        SelectRight,
        SelectUp,
        SelectDown,
        SelectHome,
        SelectEnd,
        DocumentHome,
        DocumentEnd,
        SelectDocumentHome,
        SelectDocumentEnd,
        SelectAll,
        Copy,
        Cut,
        Undo,
        Redo
    ]
);

/// The key context that every editor in `main.rs` puts around its text input.
#[allow(dead_code)] // Used by `bind_text_editor_keys`, which main.rs calls after integration.
const TEXT_INPUT_CONTEXT: &str = "TextInput";
const MAX_UNDO_DEPTH: usize = 256;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Selection {
    caret: usize,
    anchor: Option<usize>,
    preferred_column: Option<usize>,
}

impl Selection {
    fn collapsed(caret: usize) -> Self {
        Self {
            caret,
            anchor: None,
            preferred_column: None,
        }
    }

    fn between(anchor: usize, caret: usize) -> Self {
        Self {
            caret,
            anchor: (anchor != caret).then_some(anchor),
            preferred_column: None,
        }
    }

    fn range(&self) -> Option<Range<usize>> {
        let anchor = self.anchor?;
        (anchor != self.caret).then(|| anchor.min(self.caret)..anchor.max(self.caret))
    }

    fn range_or_caret(&self) -> Range<usize> {
        self.range().unwrap_or(self.caret..self.caret)
    }
}

impl Default for Selection {
    fn default() -> Self {
        Self::collapsed(0)
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct Snapshot {
    text: String,
    cursor: usize,
    anchor: Option<usize>,
}

/// Undo/redo stacks. Every snapshot is the state *before* an edit, so an
/// undo restores both the text and the selection that edit started from.
#[derive(Default)]
struct History {
    undo: Vec<Snapshot>,
    redo: Vec<Snapshot>,
}

impl History {
    fn record(&mut self, snapshot: Snapshot) {
        self.undo.push(snapshot);
        if self.undo.len() > MAX_UNDO_DEPTH {
            self.undo.remove(0);
        }
        self.redo.clear();
    }

    fn undo(&mut self, current: Snapshot) -> Option<Snapshot> {
        let previous = self.undo.pop()?;
        self.redo.push(current);
        Some(previous)
    }

    fn redo(&mut self, current: Snapshot) -> Option<Snapshot> {
        let next = self.redo.pop()?;
        self.undo.push(current);
        Some(next)
    }

    fn clear(&mut self) {
        self.undo.clear();
        self.redo.clear();
    }

    #[allow(dead_code)] // Pure history helper asserted by the unit tests.
    fn can_redo(&self) -> bool {
        !self.redo.is_empty()
    }
}

/// The last shaped layout, kept for mouse hit testing and the native
/// `EntityInputHandler` geometry queries. It is refreshed during prepaint.
#[derive(Default)]
struct LayoutCache {
    lines: Vec<ShapedLine>,
    content: String,
    bounds: Option<Bounds<Pixels>>,
    line_height: Option<Pixels>,
}

impl LayoutCache {
    fn is_current(&self, content: &str) -> bool {
        self.content == content && self.bounds.is_some() && !self.lines.is_empty()
    }

    /// Byte offset where the shaped line starts in the original content. Lines
    /// are the `split('\n')` pieces that were shaped, so each previous line
    /// contributes its length plus one normalized newline byte.
    fn line_start(&self, line_index: usize) -> usize {
        self.lines[..line_index]
            .iter()
            .map(|line| line.text.len() + 1)
            .sum()
    }

    fn index_for_point(&self, content: &str, position: Point<Pixels>) -> Option<usize> {
        if !self.is_current(content) {
            return None;
        }
        if content.is_empty() {
            return Some(0);
        }
        let bounds = self.bounds?;
        let line_height = self.line_height?;
        let last_line = self.lines.len() - 1;
        let y = position.y - bounds.top();
        let line_index = if y <= px(0.0) {
            0
        } else {
            ((y / line_height).floor() as usize).min(last_line)
        };
        let line = &self.lines[line_index];
        let x = position.x - bounds.left();
        let relative = line.closest_index_for_x(x).min(line.text.len());
        let relative = snap_to_grapheme(line, relative, x);
        let offset = (self.line_start(line_index) + relative).min(content.len());
        Some(clamp_to_char_boundary(content, offset))
    }

    /// `(shaped line index, byte offset relative to that line)` for a caret
    /// offset. `None` when the layout does not belong to `content` yet.
    fn line_for_offset(&self, content: &str, offset: usize) -> Option<(usize, usize)> {
        if self.content != content || self.lines.is_empty() {
            return None;
        }
        if content.is_empty() {
            return Some((0, 0));
        }
        let line_index =
            line_index_for_offset(content, offset).min(self.lines.len().saturating_sub(1));
        let start = self.line_start(line_index);
        let relative = offset
            .saturating_sub(start)
            .min(self.lines[line_index].text.len());
        Some((line_index, relative))
    }
}

/// Snap a byte index inside one shaped line to the closest grapheme boundary,
/// using the shaped x position to break ties. Clicking in the middle of a
/// multi-codepoint grapheme (emoji, combining sequence) must never leave the
/// caret inside the cluster.
fn snap_to_grapheme(line: &ShapedLine, relative: usize, x: Pixels) -> usize {
    let text: &str = line.text.as_ref();
    let relative = relative.min(text.len());
    if relative == 0 || relative >= text.len() {
        return relative;
    }
    let mut previous = 0;
    for (index, _) in text.grapheme_indices(true) {
        if index == relative {
            return relative;
        }
        if index > relative {
            let previous_x = line.x_for_index(previous);
            let next_x = line.x_for_index(index);
            return if (x - previous_x).abs() <= (x - next_x).abs() {
                previous
            } else {
                index
            };
        }
        previous = index;
    }
    let previous_x = line.x_for_index(previous);
    let end_x = line.x_for_index(text.len());
    if (x - previous_x).abs() <= (x - end_x).abs() {
        previous
    } else {
        text.len()
    }
}

pub struct Editor {
    pub value: Entity<String>,
    pub focus_handle: FocusHandle,
    pub cursor: usize,
    pub cursor_visible: bool,
    /// The fixed end of the selection. `None` whenever the caret is collapsed.
    pub anchor: Option<usize>,
    placeholder: SharedString,
    single_line: bool,
    preferred_column: Option<usize>,
    marked_range: Option<Range<usize>>,
    /// The content we last saw. Any mismatch with `value` is a programmatic
    /// external edit and must clear the undo history.
    last_known: String,
    history: History,
    is_selecting: bool,
    layout: Rc<RefCell<LayoutCache>>,
    scroll_handle: Option<ScrollHandle>,
    _blink_task: Task<()>,
    _subscriptions: Vec<Subscription>,
}

impl Editor {
    /// Create an editor over a string entity owned by the DesktopApp.
    pub fn over(
        value: Entity<String>,
        single_line: bool,
        placeholder: impl Into<SharedString>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let focus_handle = cx.focus_handle().tab_stop(true);

        let focus_sub = cx.on_focus(&focus_handle, window, |this, _window, cx| {
            this.start_blink(cx);
        });
        let blur_sub = cx.on_blur(&focus_handle, window, |this, _window, cx| {
            this.is_selecting = false;
            this.stop_blink(cx);
        });

        // The value is shared with DesktopApp. Internal edits record the new
        // content in `last_known` before updating the entity, so a content
        // mismatch in this observer is always an external programmatic edit
        // (clearing a commit message, loading a conflict file, ...). Such an
        // edit clears undo/redo so stale history can never be resurrected.
        let last_known = value.read(cx).clone();
        let value_sub = cx.observe(&value, |this, value, cx| {
            let content = value.read(cx);
            if content.as_str() != this.last_known {
                this.reset_for_external_change(content);
            }
            cx.notify();
        });

        Self {
            value,
            focus_handle,
            cursor: 0,
            cursor_visible: false,
            anchor: None,
            placeholder: placeholder.into(),
            single_line,
            preferred_column: None,
            marked_range: None,
            last_known,
            history: History::default(),
            is_selecting: false,
            layout: Rc::new(RefCell::new(LayoutCache::default())),
            scroll_handle: None,
            _blink_task: Task::ready(()),
            _subscriptions: vec![focus_sub, blur_sub, value_sub],
        }
    }

    pub fn text(&self, cx: &App) -> String {
        self.value.read(cx).clone()
    }

    /// Attach the scroll container that hosts this editor. Once that container
    /// is painted and has a tracked handle, caret moves scroll it by the
    /// minimum amount needed to keep the caret's line visible.
    pub fn with_scroll_handle(mut self, scroll_handle: ScrollHandle) -> Self {
        self.scroll_handle = Some(scroll_handle);
        self
    }

    /// The selected byte range, or `None` when the caret is collapsed.
    pub fn selection(&self) -> Option<Range<usize>> {
        self.selection_state().range()
    }

    /// The selected text, or `None` when there is no selection. Handles
    /// Unicode and multi-line selections.
    #[allow(dead_code)] // Public convenience for consumers and tests.
    pub fn selected_text(&self, cx: &App) -> Option<String> {
        let content = self.value.read(cx);
        extract_selection(content.as_str(), self.selection_state()).map(str::to_owned)
    }

    fn selection_state(&self) -> Selection {
        Selection {
            caret: self.cursor,
            anchor: self.anchor,
            preferred_column: self.preferred_column,
        }
    }

    fn set_selection_state(&mut self, selection: Selection) {
        self.cursor = selection.caret;
        self.anchor = selection.anchor.filter(|anchor| *anchor != selection.caret);
        self.preferred_column = selection.preferred_column;
        // Moving the caret ends any composition that was tracked by the IME.
        self.marked_range = None;
        self.scroll_caret_into_view();
    }

    fn scroll_caret_into_view(&self) {
        let Some(scroll_handle) = self.scroll_handle.as_ref() else {
            return;
        };
        let viewport = scroll_handle.bounds();
        if viewport.size.height <= px(0.) {
            return;
        }
        let Some(content_bounds) = scroll_handle.bounds_for_item(0) else {
            return;
        };
        let Some(line_height) = self.layout.borrow().line_height else {
            return;
        };
        if line_height <= px(0.) {
            return;
        }

        let line = cursor_line_and_offset(&self.last_known, self.cursor).0;
        let offset = scroll_handle.offset();
        // ScrollHandle child bounds are in unscrolled content coordinates; the
        // scroll offset shifts them into the viewport. This mirrors GPUI's own
        // ScrollHandle::scroll_to_active_item calculation, per caret line.
        let line_top = content_bounds.top() + offset.y + line_height * line as f32;
        let line_bottom = line_top + line_height;
        let mut next_y = offset.y;
        if line_top < viewport.top() {
            next_y += viewport.top() - line_top;
        } else if line_bottom > viewport.bottom() {
            next_y -= line_bottom - viewport.bottom();
        }
        // Do not clamp to the previous frame's max_offset: inserting a line
        // grows the content, and the next prepaint clamps the offset against
        // the new (larger) maximum. Clamping to the stale maximum here would
        // leave a newly inserted trailing line one step below the viewport.
        let next_y = next_y.min(px(0.));
        if next_y != offset.y {
            scroll_handle.set_offset(point(offset.x, next_y));
        }
    }

    fn reset_for_external_change(&mut self, content: &str) {
        self.history.clear();
        self.last_known = content.to_string();
        self.cursor = clamp_to_char_boundary(content, self.cursor);
        self.anchor = None;
        self.preferred_column = None;
        self.marked_range = None;
        self.is_selecting = false;
    }

    /// Read the current content, first noticing an external change that has
    /// been written to the shared entity but whose observer has not run yet.
    fn current_text(&mut self, cx: &mut Context<Self>) -> String {
        let content = self.text(cx);
        if content != self.last_known {
            self.reset_for_external_change(&content);
        }
        content
    }

    fn start_blink(&mut self, cx: &mut Context<Self>) {
        self.cursor_visible = true;
        self.scroll_caret_into_view();
        self._blink_task = Self::spawn_blink_task(cx);
    }

    fn stop_blink(&mut self, cx: &mut Context<Self>) {
        self.cursor_visible = false;
        self._blink_task = Task::ready(());
        cx.notify();
    }

    fn spawn_blink_task(cx: &mut Context<Self>) -> Task<()> {
        cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor()
                    .timer(Duration::from_millis(500))
                    .await;
                let result = this.update(cx, |editor, cx| {
                    editor.cursor_visible = !editor.cursor_visible;
                    cx.notify();
                });
                if result.is_err() {
                    break;
                }
            }
        })
    }

    fn reset_blink(&mut self, cx: &mut Context<Self>) {
        self.cursor_visible = true;
        self._blink_task = Self::spawn_blink_task(cx);
    }

    fn move_selection<F>(&mut self, window: &mut Window, cx: &mut Context<Self>, motion: F)
    where
        F: FnOnce(&str, Selection) -> Selection,
    {
        let content = self.current_text(cx);
        let selection = motion(&content, self.selection_state());
        self.set_selection_state(selection);
        window.notify_text_selection_changed(&self.focus_handle);
        self.reset_blink(cx);
        cx.notify();
    }

    pub fn left(&mut self, _: &Left, window: &mut Window, cx: &mut Context<Self>) {
        self.move_selection(window, cx, move_left);
    }

    pub fn right(&mut self, _: &Right, window: &mut Window, cx: &mut Context<Self>) {
        self.move_selection(window, cx, move_right);
    }

    pub fn up(&mut self, _: &Up, window: &mut Window, cx: &mut Context<Self>) {
        self.move_selection(window, cx, move_up);
    }

    pub fn down(&mut self, _: &Down, window: &mut Window, cx: &mut Context<Self>) {
        self.move_selection(window, cx, move_down);
    }

    pub fn home(&mut self, _: &Home, window: &mut Window, cx: &mut Context<Self>) {
        self.move_selection(window, cx, move_home);
    }

    pub fn end(&mut self, _: &End, window: &mut Window, cx: &mut Context<Self>) {
        self.move_selection(window, cx, move_end);
    }

    pub fn select_left(&mut self, _: &SelectLeft, window: &mut Window, cx: &mut Context<Self>) {
        self.move_selection(window, cx, select_left);
    }

    pub fn select_right(&mut self, _: &SelectRight, window: &mut Window, cx: &mut Context<Self>) {
        self.move_selection(window, cx, select_right);
    }

    pub fn select_up(&mut self, _: &SelectUp, window: &mut Window, cx: &mut Context<Self>) {
        self.move_selection(window, cx, select_up);
    }

    pub fn select_down(&mut self, _: &SelectDown, window: &mut Window, cx: &mut Context<Self>) {
        self.move_selection(window, cx, select_down);
    }

    pub fn select_home(&mut self, _: &SelectHome, window: &mut Window, cx: &mut Context<Self>) {
        self.move_selection(window, cx, select_home);
    }

    pub fn select_end(&mut self, _: &SelectEnd, window: &mut Window, cx: &mut Context<Self>) {
        self.move_selection(window, cx, select_end);
    }

    pub fn document_home(&mut self, _: &DocumentHome, window: &mut Window, cx: &mut Context<Self>) {
        self.move_selection(window, cx, move_document_home);
    }

    pub fn document_end(&mut self, _: &DocumentEnd, window: &mut Window, cx: &mut Context<Self>) {
        self.move_selection(window, cx, move_document_end);
    }

    pub fn select_document_home(
        &mut self,
        _: &SelectDocumentHome,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.move_selection(window, cx, select_document_home);
    }

    pub fn select_document_end(
        &mut self,
        _: &SelectDocumentEnd,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.move_selection(window, cx, select_document_end);
    }

    pub fn select_all(&mut self, _: &SelectAll, window: &mut Window, cx: &mut Context<Self>) {
        self.move_selection(window, cx, |content, _| select_all(content));
    }

    fn delete_in_direction(&mut self, forward: bool, window: &mut Window, cx: &mut Context<Self>) {
        let content = self.current_text(cx);
        let Some(range) = deletion_range(&content, self.selection_state(), forward) else {
            return;
        };
        self.apply_replacement(&content, range, "", true, cx);
        window.notify_text_input_changed(&self.focus_handle);
        window.notify_text_selection_changed(&self.focus_handle);
    }

    pub fn backspace(&mut self, _: &Backspace, window: &mut Window, cx: &mut Context<Self>) {
        self.delete_in_direction(false, window, cx);
    }

    pub fn delete(&mut self, _: &Delete, window: &mut Window, cx: &mut Context<Self>) {
        self.delete_in_direction(true, window, cx);
    }

    pub fn insert_newline(&mut self, cx: &mut Context<Self>) {
        if self.single_line {
            return;
        }
        let content = self.current_text(cx);
        let range = clamp_range(&content, self.selection_state().range_or_caret());
        self.apply_replacement(&content, range, "\n", true, cx);
    }

    pub fn copy(&mut self, _: &Copy, _window: &mut Window, cx: &mut Context<Self>) {
        let content = self.current_text(cx);
        if let Some(text) = extract_selection(&content, self.selection_state()) {
            cx.write_to_clipboard(ClipboardItem::new_string(text.to_string()));
        }
    }

    pub fn cut(&mut self, _: &Cut, window: &mut Window, cx: &mut Context<Self>) {
        let content = self.current_text(cx);
        let Some(range) = self.selection_state().range() else {
            return;
        };
        let range = clamp_range(&content, range);
        let removed = content[range.clone()].to_string();
        cx.write_to_clipboard(ClipboardItem::new_string(removed));
        self.apply_replacement(&content, range, "", true, cx);
        window.notify_text_input_changed(&self.focus_handle);
        window.notify_text_selection_changed(&self.focus_handle);
    }

    pub fn paste(&mut self, _: &Paste, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(text) = cx.read_from_clipboard().and_then(|item| item.text()) {
            self.replace_text_in_range(None, &text, window, cx);
        }
    }

    pub fn undo(&mut self, _: &Undo, window: &mut Window, cx: &mut Context<Self>) {
        let _ = self.current_text(cx);
        let current = self.current_snapshot();
        let Some(previous) = self.history.undo(current) else {
            return;
        };
        self.restore_snapshot(previous, window, cx);
    }

    pub fn redo(&mut self, _: &Redo, window: &mut Window, cx: &mut Context<Self>) {
        let _ = self.current_text(cx);
        let current = self.current_snapshot();
        let Some(next) = self.history.redo(current) else {
            return;
        };
        self.restore_snapshot(next, window, cx);
    }

    fn current_snapshot(&self) -> Snapshot {
        Snapshot {
            text: self.last_known.clone(),
            cursor: self.cursor,
            anchor: self.anchor,
        }
    }

    fn push_undo_snapshot(&mut self, content: &str) {
        self.history.record(Snapshot {
            text: content.to_string(),
            cursor: self.cursor,
            anchor: self.anchor,
        });
    }

    /// Replace `range` with `replacement` (already normalized), record an undo
    /// snapshot when `push_undo` is set, and move the caret to the end of the
    /// inserted text. Returns whether the text actually changed.
    fn apply_replacement(
        &mut self,
        content: &str,
        range: Range<usize>,
        replacement: &str,
        push_undo: bool,
        cx: &mut Context<Self>,
    ) -> bool {
        let range = clamp_range(content, range);
        let new_content = replace_range(content, range.clone(), replacement);
        let changed = new_content != content;
        if changed {
            if push_undo {
                self.push_undo_snapshot(content);
            }
            self.last_known = new_content.clone();
            self.value.update(cx, |value, cx| {
                *value = new_content;
                cx.notify();
            });
        }
        self.cursor = range.start + replacement.len();
        self.anchor = None;
        self.preferred_column = None;
        self.marked_range = None;
        self.scroll_caret_into_view();
        self.reset_blink(cx);
        cx.notify();
        changed
    }

    fn restore_snapshot(
        &mut self,
        snapshot: Snapshot,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let changed = self.last_known != snapshot.text;
        let cursor = clamp_to_char_boundary(&snapshot.text, snapshot.cursor);
        let anchor = snapshot
            .anchor
            .map(|anchor| clamp_to_char_boundary(&snapshot.text, anchor))
            .filter(|anchor| *anchor != cursor);
        if changed {
            self.last_known = snapshot.text.clone();
            self.value.update(cx, |value, cx| {
                *value = snapshot.text;
                cx.notify();
            });
        }
        self.cursor = cursor;
        self.anchor = anchor;
        self.preferred_column = None;
        self.marked_range = None;
        self.is_selecting = false;
        self.scroll_caret_into_view();
        self.reset_blink(cx);
        if changed {
            window.notify_text_input_changed(&self.focus_handle);
        }
        window.notify_text_selection_changed(&self.focus_handle);
        cx.notify();
    }

    // ------------------------------------------------------------------
    // Mouse interaction.
    // ------------------------------------------------------------------

    fn on_mouse_down(
        &mut self,
        event: &MouseDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let content = self.current_text(cx);
        let Some(offset) = self
            .layout
            .borrow()
            .index_for_point(&content, event.position)
        else {
            return;
        };
        let selection = if event.modifiers.shift {
            Selection::between(self.anchor.unwrap_or(self.cursor), offset)
        } else if event.click_count >= 3 {
            line_selection_at(&content, offset)
        } else if event.click_count == 2 {
            word_selection_at(&content, offset)
        } else {
            Selection::collapsed(offset)
        };
        self.set_selection_state(selection);
        self.is_selecting = true;
        window.notify_text_selection_changed(&self.focus_handle);
        self.reset_blink(cx);
        cx.notify();
    }

    fn on_mouse_move(
        &mut self,
        event: &MouseMoveEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !self.is_selecting || !event.dragging() {
            return;
        }
        let content = self.current_text(cx);
        let Some(offset) = self
            .layout
            .borrow()
            .index_for_point(&content, event.position)
        else {
            return;
        };
        let selection = Selection::between(self.anchor.unwrap_or(self.cursor), offset);
        if selection == self.selection_state() {
            return;
        }
        self.set_selection_state(selection);
        window.notify_text_selection_changed(&self.focus_handle);
        cx.notify();
    }

    fn on_mouse_up(&mut self, _: &MouseUpEvent, _window: &mut Window, _cx: &mut Context<Self>) {
        self.is_selecting = false;
    }
}

fn single_line(text: &str) -> String {
    text.chars()
        .map(|character| {
            if character == '\r' || character == '\n' {
                ' '
            } else {
                character
            }
        })
        .collect()
}

/// Normalize clipboard/IME input the same way the old editor did: every CR
/// and LF becomes a space in single-line editors, and CRLF/CR become LF in
/// multi-line editors.
fn normalized_input(text: &str, flatten: bool) -> String {
    if flatten {
        single_line(text)
    } else {
        text.replace("\r\n", "\n").replace('\r', "\n")
    }
}

fn previous_boundary(content: &str, offset: usize) -> usize {
    let offset = offset.min(content.len());
    content
        .grapheme_indices(true)
        .rev()
        .find_map(|(idx, _)| (idx < offset).then_some(idx))
        .unwrap_or(0)
}

fn next_boundary(content: &str, offset: usize) -> usize {
    let offset = offset.min(content.len());
    content
        .grapheme_indices(true)
        .find_map(|(idx, _)| (idx > offset).then_some(idx))
        .unwrap_or(content.len())
}

fn clamp_to_char_boundary(content: &str, mut offset: usize) -> usize {
    offset = offset.min(content.len());
    while offset > 0 && !content.is_char_boundary(offset) {
        offset -= 1;
    }
    offset
}

fn clamp_range(content: &str, range: Range<usize>) -> Range<usize> {
    let (start, end) = if range.start <= range.end {
        (range.start, range.end)
    } else {
        (range.end, range.start)
    };
    let start = clamp_to_char_boundary(content, start);
    let end = clamp_to_char_boundary(content, end).max(start);
    start..end
}

fn offset_from_utf16(content: &str, offset: usize) -> usize {
    let mut utf8_offset = 0;
    let mut utf16_count = 0;
    for ch in content.chars() {
        if utf16_count >= offset {
            break;
        }
        utf16_count += ch.len_utf16();
        utf8_offset += ch.len_utf8();
    }
    utf8_offset
}

fn offset_to_utf16(content: &str, offset: usize) -> usize {
    let mut utf16_offset = 0;
    let mut utf8_count = 0;
    for ch in content.chars() {
        if utf8_count >= offset {
            break;
        }
        utf8_count += ch.len_utf8();
        utf16_offset += ch.len_utf16();
    }
    utf16_offset
}

fn range_to_utf16(content: &str, range: &Range<usize>) -> Range<usize> {
    offset_to_utf16(content, range.start)..offset_to_utf16(content, range.end)
}

fn range_from_utf16(content: &str, range_utf16: &Range<usize>) -> Range<usize> {
    offset_from_utf16(content, range_utf16.start)..offset_from_utf16(content, range_utf16.end)
}

/// Platform UTF-16 ranges are clamped and always land on UTF-8 boundaries so
/// malformed or stale native ranges can never panic a slice.
fn range_from_utf16_clamped(content: &str, range_utf16: &Range<usize>) -> Range<usize> {
    clamp_range(content, range_from_utf16(content, range_utf16))
}

/// Logical lines for caret movement. A `\r\n` is one line terminator; the
/// returned `end` excludes it, and lone `\r` stays inside the line because
/// the renderer only splits on `\n`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct LineSpan {
    start: usize,
    end: usize,
}

fn line_spans(content: &str) -> Vec<LineSpan> {
    let bytes = content.as_bytes();
    let mut spans = Vec::new();
    let mut start = 0;
    for (index, byte) in bytes.iter().enumerate() {
        if *byte == b'\n' {
            let mut end = index;
            if end > start && bytes[end - 1] == b'\r' {
                end -= 1;
            }
            spans.push(LineSpan { start, end });
            start = index + 1;
        }
    }
    spans.push(LineSpan {
        start,
        end: content.len(),
    });
    spans
}

fn line_index_for_offset(content: &str, offset: usize) -> usize {
    let offset = offset.min(content.len());
    content.as_bytes()[..offset]
        .iter()
        .filter(|byte| **byte == b'\n')
        .count()
}

fn current_line_span(content: &str, offset: usize) -> LineSpan {
    let spans = line_spans(content);
    let index = line_index_for_offset(content, offset).min(spans.len() - 1);
    spans[index]
}

fn column_in_span(content: &str, span: &LineSpan, offset: usize) -> usize {
    let end = offset.clamp(span.start, span.end);
    content[span.start..end].graphemes(true).count()
}

fn offset_for_column(content: &str, span: &LineSpan, column: usize) -> usize {
    if column == 0 {
        return span.start;
    }
    for (count, (index, _)) in content[span.start..span.end]
        .grapheme_indices(true)
        .enumerate()
    {
        if count == column {
            return span.start + index;
        }
    }
    span.end
}

fn move_vertical(content: &str, selection: Selection, delta: isize) -> Selection {
    let spans = line_spans(content);
    let line = line_index_for_offset(content, selection.caret).min(spans.len() - 1);
    let column = selection
        .preferred_column
        .unwrap_or_else(|| column_in_span(content, &spans[line], selection.caret));
    let target = (line as isize + delta).clamp(0, spans.len() as isize - 1) as usize;
    let caret = offset_for_column(content, &spans[target], column);
    Selection {
        caret,
        anchor: selection.anchor.filter(|anchor| *anchor != caret),
        preferred_column: Some(column),
    }
}

fn move_left(content: &str, selection: Selection) -> Selection {
    match selection.range() {
        Some(range) => Selection::collapsed(range.start),
        None => Selection::collapsed(previous_boundary(content, selection.caret)),
    }
}

fn move_right(content: &str, selection: Selection) -> Selection {
    match selection.range() {
        Some(range) => Selection::collapsed(range.end),
        None => Selection::collapsed(next_boundary(content, selection.caret)),
    }
}

fn move_up(content: &str, selection: Selection) -> Selection {
    let selection = match selection.range() {
        Some(range) => Selection::collapsed(range.start),
        None => selection,
    };
    move_vertical(content, selection, -1)
}

fn move_down(content: &str, selection: Selection) -> Selection {
    let selection = match selection.range() {
        Some(range) => Selection::collapsed(range.end),
        None => selection,
    };
    move_vertical(content, selection, 1)
}

fn move_home(content: &str, selection: Selection) -> Selection {
    Selection::collapsed(current_line_span(content, selection.caret).start)
}

fn move_end(content: &str, selection: Selection) -> Selection {
    Selection::collapsed(current_line_span(content, selection.caret).end)
}

fn select_left(content: &str, selection: Selection) -> Selection {
    let anchor = selection.anchor.unwrap_or(selection.caret);
    Selection::between(anchor, previous_boundary(content, selection.caret))
}

fn select_right(content: &str, selection: Selection) -> Selection {
    let anchor = selection.anchor.unwrap_or(selection.caret);
    Selection::between(anchor, next_boundary(content, selection.caret))
}

fn select_up(content: &str, selection: Selection) -> Selection {
    let anchor = selection.anchor.unwrap_or(selection.caret);
    let extended = Selection {
        caret: selection.caret,
        anchor: Some(anchor),
        preferred_column: selection.preferred_column,
    };
    move_vertical(content, extended, -1)
}

fn select_down(content: &str, selection: Selection) -> Selection {
    let anchor = selection.anchor.unwrap_or(selection.caret);
    let extended = Selection {
        caret: selection.caret,
        anchor: Some(anchor),
        preferred_column: selection.preferred_column,
    };
    move_vertical(content, extended, 1)
}

fn select_home(content: &str, selection: Selection) -> Selection {
    let anchor = selection.anchor.unwrap_or(selection.caret);
    let caret = current_line_span(content, selection.caret).start;
    Selection::between(anchor, caret)
}

fn select_end(content: &str, selection: Selection) -> Selection {
    let anchor = selection.anchor.unwrap_or(selection.caret);
    let caret = current_line_span(content, selection.caret).end;
    Selection::between(anchor, caret)
}

fn move_document_home(_: &str, _: Selection) -> Selection {
    Selection::collapsed(0)
}

fn move_document_end(content: &str, _: Selection) -> Selection {
    Selection::collapsed(content.len())
}

fn select_document_home(_: &str, selection: Selection) -> Selection {
    let anchor = selection.anchor.unwrap_or(selection.caret);
    Selection::between(anchor, 0)
}

fn select_document_end(content: &str, selection: Selection) -> Selection {
    let anchor = selection.anchor.unwrap_or(selection.caret);
    Selection::between(anchor, content.len())
}

/// Select the Unicode word (or whitespace/punctuation segment) at `offset`.
/// At a boundary, a non-whitespace segment ending at the caret wins; otherwise
/// the next segment starting there is selected. An empty/no-boundary position
/// collapses at the caret instead of creating an empty anchor.
fn word_selection_at(content: &str, offset: usize) -> Selection {
    let offset = clamp_to_char_boundary(content, offset);
    if content.is_empty() {
        return Selection::collapsed(0);
    }
    if offset > 0 {
        for (start, word) in content.split_word_bound_indices() {
            let end = start + word.len();
            if end == offset && !word.chars().all(|character| character.is_whitespace()) {
                return Selection::between(start, end);
            }
        }
    }
    for (start, word) in content.split_word_bound_indices() {
        let end = start + word.len();
        if start <= offset && offset < end {
            return Selection::between(start, end);
        }
    }
    for (start, word) in content.split_word_bound_indices() {
        if start == offset {
            return Selection::between(start, start + word.len());
        }
    }
    Selection::collapsed(offset)
}

/// Select the whole logical line at `offset`, including its line terminator
/// when one exists. The terminator may be `\n` or `\r\n`; a final line without
/// a terminator ends at the document end.
fn line_selection_at(content: &str, offset: usize) -> Selection {
    let span = current_line_span(content, offset);
    let end = content[span.end..]
        .find('\n')
        .map_or(content.len(), |relative| span.end + relative + 1);
    Selection::between(span.start, end)
}

/// Split one shaped line into byte ranges, marking the part overlapped by the
/// active IME composition range. `line_start` is the line's absolute byte
/// offset in the editor content; returned ranges are relative to the line.
fn marked_line_segments(
    line_start: usize,
    line_len: usize,
    marked: Option<&Range<usize>>,
) -> Vec<(Range<usize>, bool)> {
    let Some(marked) = marked else {
        return vec![(0..line_len, false)];
    };
    let line_end = line_start + line_len;
    let start = marked.start.max(line_start).min(line_end);
    let end = marked.end.max(start).min(line_end);
    if start >= end {
        return vec![(0..line_len, false)];
    }
    let start = start - line_start;
    let end = end - line_start;
    let mut segments = Vec::with_capacity(3);
    if start > 0 {
        segments.push((0..start, false));
    }
    segments.push((start..end, true));
    if end < line_len {
        segments.push((end..line_len, false));
    }
    segments
}

fn select_all(content: &str) -> Selection {
    Selection::between(0, content.len())
}

/// The byte range a Backspace/Delete should remove, preferring an active
/// selection and otherwise the adjacent grapheme. `None` means a safe no-op.
fn deletion_range(content: &str, selection: Selection, forward: bool) -> Option<Range<usize>> {
    if let Some(range) = selection.range() {
        return Some(range);
    }
    if forward {
        (selection.caret < content.len())
            .then(|| selection.caret..next_boundary(content, selection.caret))
    } else {
        (selection.caret > 0).then(|| previous_boundary(content, selection.caret)..selection.caret)
    }
}

fn extract_selection(content: &str, selection: Selection) -> Option<&str> {
    let range = clamp_range(content, selection.range()?);
    Some(&content[range])
}

fn replace_range(content: &str, range: Range<usize>, replacement: &str) -> String {
    let range = clamp_range(content, range);
    let mut result =
        String::with_capacity(content.len() - (range.end - range.start) + replacement.len());
    result.push_str(&content[..range.start]);
    result.push_str(replacement);
    result.push_str(&content[range.end..]);
    result
}

#[allow(dead_code)] // Pure editing helper covered by unit tests.
fn insert_text(
    content: &str,
    selection: Selection,
    input: &str,
    flatten: bool,
) -> (String, Selection) {
    let replacement = normalized_input(input, flatten);
    let range = clamp_range(content, selection.range_or_caret());
    let new_content = replace_range(content, range.clone(), &replacement);
    (
        new_content,
        Selection::collapsed(range.start + replacement.len()),
    )
}

#[allow(dead_code)] // Pure editing helper covered by unit tests.
fn backspace_text(content: &str, selection: Selection) -> Option<(String, Selection)> {
    let range = clamp_range(content, deletion_range(content, selection, false)?);
    Some((
        replace_range(content, range.clone(), ""),
        Selection::collapsed(range.start),
    ))
}

#[allow(dead_code)] // Pure editing helper covered by unit tests.
fn delete_text(content: &str, selection: Selection) -> Option<(String, Selection)> {
    let range = clamp_range(content, deletion_range(content, selection, true)?);
    Some((
        replace_range(content, range.clone(), ""),
        Selection::collapsed(range.start),
    ))
}

/// Cut a non-empty selection: returns `(removed text, remaining content, selection)`.
#[allow(dead_code)] // Pure editing helper covered by unit tests.
fn cut_text(content: &str, selection: Selection) -> Option<(String, String, Selection)> {
    let range = clamp_range(content, selection.range()?);
    let removed = content[range.clone()].to_string();
    let remaining = replace_range(content, range.clone(), "");
    Some((removed, remaining, Selection::collapsed(range.start)))
}

impl Focusable for Editor {
    fn focus_handle(&self, _cx: &App) -> FocusHandle {
        self.focus_handle.clone()
    }
}

impl EntityInputHandler for Editor {
    fn text_for_range(
        &mut self,
        range_utf16: Range<usize>,
        actual_range: &mut Option<Range<usize>>,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<String> {
        let content = self.current_text(cx);
        let range = range_from_utf16_clamped(&content, &range_utf16);
        actual_range.replace(range_to_utf16(&content, &range));
        Some(content[range].to_string())
    }

    fn selected_text_range(
        &mut self,
        _ignore_disabled_input: bool,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<UTF16Selection> {
        let content = self.current_text(cx);
        let selection = self.selection_state();
        let range = selection
            .range()
            .unwrap_or(selection.caret..selection.caret);
        let range = clamp_range(&content, range);
        Some(UTF16Selection {
            range: range_to_utf16(&content, &range),
            reversed: selection
                .anchor
                .is_some_and(|anchor| anchor > selection.caret),
        })
    }

    fn marked_text_range(
        &self,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<Range<usize>> {
        let content = self.value.read(cx);
        self.marked_range
            .clone()
            .map(|range| range_to_utf16(content.as_str(), &clamp_range(content.as_str(), range)))
    }

    fn unmark_text(&mut self, window: &mut Window, _cx: &mut Context<Self>) {
        if self.marked_range.take().is_some() {
            window.notify_text_input_changed(&self.focus_handle);
        }
    }

    fn replace_text_in_range(
        &mut self,
        range_utf16: Option<Range<usize>>,
        new_text: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let content = self.current_text(cx);
        let range = match range_utf16 {
            Some(range) => range_from_utf16_clamped(&content, &range),
            None => self
                .marked_range
                .clone()
                .or_else(|| self.selection_state().range())
                .unwrap_or(self.cursor..self.cursor),
        };
        let range = clamp_range(&content, range);
        let replacement = normalized_input(new_text, self.single_line);
        // A platform commit while composition is marked is the tail of the
        // same user edit; it must not add a second undo step.
        let continuing_composition = self.marked_range.is_some();
        self.apply_replacement(&content, range, &replacement, !continuing_composition, cx);
        window.notify_text_input_changed(&self.focus_handle);
        window.notify_text_selection_changed(&self.focus_handle);
    }

    fn replace_and_mark_text_in_range(
        &mut self,
        range_utf16: Option<Range<usize>>,
        new_text: &str,
        new_selected_range_utf16: Option<Range<usize>>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let content = self.current_text(cx);
        let range = match range_utf16 {
            Some(range) => range_from_utf16_clamped(&content, &range),
            None => self
                .marked_range
                .clone()
                .or_else(|| self.selection_state().range())
                .unwrap_or(self.cursor..self.cursor),
        };
        let range = clamp_range(&content, range);
        let replacement = normalized_input(new_text, self.single_line);
        let continuing_composition = self.marked_range.is_some();
        self.apply_replacement(
            &content,
            range.clone(),
            &replacement,
            !continuing_composition,
            cx,
        );
        if !replacement.is_empty() {
            self.marked_range = Some(range.start..range.start + replacement.len());
        }
        if let Some(selected_utf16) = new_selected_range_utf16 {
            let inserted_utf16 = replacement.encode_utf16().count();
            let start_utf16 = selected_utf16.start.min(inserted_utf16);
            let end_utf16 = selected_utf16.end.min(inserted_utf16).max(start_utf16);
            let start = range.start + offset_from_utf16(&replacement, start_utf16);
            let end = range.start + offset_from_utf16(&replacement, end_utf16);
            self.cursor = end;
            self.anchor = (start != end).then_some(start);
            self.preferred_column = None;
            self.scroll_caret_into_view();
        }
        window.notify_text_input_changed(&self.focus_handle);
        window.notify_text_selection_changed(&self.focus_handle);
        cx.notify();
    }

    fn set_selected_text_range(
        &mut self,
        range_utf16: Range<usize>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let content = self.current_text(cx);
        let range = range_from_utf16_clamped(&content, &range_utf16);
        self.cursor = range.end;
        self.anchor = (range.start != range.end).then_some(range.start);
        self.preferred_column = None;
        self.marked_range = None;
        self.scroll_caret_into_view();
        window.notify_text_selection_changed(&self.focus_handle);
        cx.notify();
    }

    fn text_length_utf16(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> Option<usize> {
        Some(offset_to_utf16(&self.text(cx), usize::MAX))
    }

    fn bounds_for_range(
        &mut self,
        range_utf16: Range<usize>,
        bounds: Bounds<Pixels>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<Bounds<Pixels>> {
        let content = self.text(cx);
        let cache = self.layout.borrow();
        if cache.content != content || cache.lines.is_empty() {
            return None;
        }
        let line_height = cache.line_height.unwrap_or_else(|| window.line_height());
        let range = range_from_utf16_clamped(&content, &range_utf16);
        let (start_line, start_offset) = cache.line_for_offset(&content, range.start)?;
        let (end_line, end_offset) = cache.line_for_offset(&content, range.end)?;
        let start = point(
            bounds.left() + cache.lines[start_line].x_for_index(start_offset),
            bounds.top() + line_height * start_line as f32,
        );
        let end = point(
            bounds.left() + cache.lines[end_line].x_for_index(end_offset),
            bounds.top() + line_height * (end_line + 1) as f32,
        );
        Some(Bounds::from_corners(start, end))
    }

    fn selection_bounds_for_range(
        &mut self,
        range_utf16: Range<usize>,
        bounds: Bounds<Pixels>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Vec<Bounds<Pixels>> {
        let content = self.text(cx);
        let cache = self.layout.borrow();
        if cache.content != content || cache.lines.is_empty() {
            return Vec::new();
        }
        let line_height = cache.line_height.unwrap_or_else(|| window.line_height());
        let range = range_from_utf16_clamped(&content, &range_utf16);
        if range.is_empty() {
            return Vec::new();
        }
        selection_rectangles(&range, &cache.lines, line_height, bounds.origin, px(6.))
    }

    fn character_index_for_point(
        &mut self,
        position: Point<Pixels>,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<usize> {
        let content = self.text(cx);
        let offset = self.layout.borrow().index_for_point(&content, position)?;
        Some(offset_to_utf16(&content, offset))
    }
}

impl gpui::Render for Editor {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Editor>) -> impl IntoElement {
        EditorText {
            editor: cx.entity(),
            layout: self.layout.clone(),
        }
    }
}

struct EditorText {
    editor: Entity<Editor>,
    layout: Rc<RefCell<LayoutCache>>,
}

struct EditorTextPrepaint {
    lines: Vec<ShapedLine>,
    selection: Vec<PaintQuad>,
    cursor: Option<PaintQuad>,
}

impl Element for EditorText {
    type RequestLayoutState = ();
    type PrepaintState = EditorTextPrepaint;

    fn id(&self) -> Option<gpui::ElementId> {
        None
    }

    fn source_location(&self) -> Option<&'static core::panic::Location<'static>> {
        None
    }

    fn request_layout(
        &mut self,
        _id: Option<&gpui::GlobalElementId>,
        _inspector_id: Option<&gpui::InspectorElementId>,
        window: &mut Window,
        cx: &mut App,
    ) -> (LayoutId, Self::RequestLayoutState) {
        let editor = self.editor.read(cx);
        let content = editor.value.read(cx);
        let line_count = content.split('\n').count().max(1);
        let line_height = window.line_height();
        let mut style = Style::default();
        style.size.width = relative(1.).into();
        style.size.height = (line_height * line_count as f32).into();
        (window.request_layout(style, [], cx), ())
    }

    fn prepaint(
        &mut self,
        _id: Option<&gpui::GlobalElementId>,
        _inspector_id: Option<&gpui::InspectorElementId>,
        bounds: Bounds<Pixels>,
        _request_layout: &mut Self::RequestLayoutState,
        window: &mut Window,
        cx: &mut App,
    ) -> Self::PrepaintState {
        let editor = self.editor.read(cx);
        let content = editor.value.read(cx).clone();
        let cursor_offset = editor.cursor.min(content.len());
        let cursor_visible = editor.cursor_visible;
        let is_focused = editor.focus_handle.is_focused(window);
        let selection = editor.selection();

        let style = window.text_style();
        let text_color = style.color;
        let font_size = style.font_size.to_pixels(window.rem_size());
        let line_height = window.line_height();

        let is_placeholder = content.is_empty();

        let lines: Vec<ShapedLine> = if is_placeholder {
            let placeholder = editor.placeholder.clone();
            let run = TextRun {
                len: placeholder.len(),
                font: style.font(),
                color: hsla(215. / 360., 0.15, 0.62, 0.80),
                background_color: None,
                underline: None,
                strikethrough: None,
            };
            vec![
                window
                    .text_system()
                    .shape_line(placeholder, font_size, &[run], None),
            ]
        } else {
            let mut line_start = 0;
            content
                .split('\n')
                .map(|line_str| {
                    let line_end = line_start + line_str.len();
                    let segments = marked_line_segments(
                        line_start,
                        line_str.len(),
                        editor.marked_range.as_ref(),
                    );
                    let text: SharedString = SharedString::from(line_str.to_string());
                    let runs: Vec<TextRun> = segments
                        .into_iter()
                        .map(|(range, is_marked)| TextRun {
                            len: range.len(),
                            font: style.font(),
                            color: text_color,
                            background_color: None,
                            underline: is_marked.then_some(gpui::UnderlineStyle {
                                thickness: px(1.),
                                color: Some(text_color),
                                wavy: false,
                            }),
                            strikethrough: None,
                        })
                        .collect();
                    let shaped = window
                        .text_system()
                        .shape_line(text, font_size, &runs, None);
                    line_start = line_end + 1;
                    shaped
                })
                .collect()
        };

        let selection_quads = if !is_placeholder {
            selection
                .as_ref()
                .map(|range| {
                    selection_rectangles(range, &lines, line_height, bounds.origin, px(6.))
                        .into_iter()
                        .map(|rect| fill(rect, rgba(0x6ea8fe4d)))
                        .collect::<Vec<_>>()
                })
                .unwrap_or_default()
        } else {
            Vec::new()
        };

        // Keep the shaped lines for click hit testing and native IME bounds
        // until the next prepaint. Cloning is cheap: glyph layouts are Arcs.
        *self.layout.borrow_mut() = LayoutCache {
            lines: lines.clone(),
            content: content.clone(),
            bounds: Some(bounds),
            line_height: Some(line_height),
        };

        let cursor = if is_focused && cursor_visible && !is_placeholder {
            let (cursor_line, offset_in_line) = cursor_line_and_offset(&content, cursor_offset);
            let cursor_line = cursor_line.min(lines.len().saturating_sub(1));
            let offset_in_line = offset_in_line.min(lines[cursor_line].text.len());
            let cursor_x = lines[cursor_line].x_for_index(offset_in_line);
            Some(fill(
                Bounds::new(
                    point(
                        bounds.left() + cursor_x,
                        bounds.top() + line_height * cursor_line as f32,
                    ),
                    size(px(1.5), line_height),
                ),
                text_color,
            ))
        } else if is_focused && cursor_visible && is_placeholder {
            Some(fill(
                Bounds::new(
                    point(bounds.left(), bounds.top()),
                    size(px(1.5), line_height),
                ),
                text_color,
            ))
        } else {
            None
        };

        EditorTextPrepaint {
            lines,
            selection: selection_quads,
            cursor,
        }
    }

    fn paint(
        &mut self,
        _id: Option<&gpui::GlobalElementId>,
        _inspector_id: Option<&gpui::InspectorElementId>,
        bounds: Bounds<Pixels>,
        _request_layout: &mut Self::RequestLayoutState,
        prepaint: &mut Self::PrepaintState,
        window: &mut Window,
        cx: &mut App,
    ) {
        let focus_handle = self.editor.read(cx).focus_handle.clone();
        window.handle_input(
            &focus_handle,
            ElementInputHandler::new(bounds, self.editor.clone()),
            cx,
        );

        for selection in prepaint.selection.drain(..) {
            window.paint_quad(selection);
        }

        let line_height = window.line_height();
        for (i, line) in prepaint.lines.iter().enumerate() {
            let origin = point(bounds.left(), bounds.top() + line_height * i as f32);
            line.paint(origin, line_height, gpui::TextAlign::Left, None, window, cx)
                .unwrap();
        }

        if let Some(cursor) = prepaint.cursor.take() {
            window.paint_quad(cursor);
        }
    }
}

/// Selection rectangles for a range, split per shaped line. The selected
/// newline after a line gets a small extra rectangle so a multi-line
/// selection visibly highlights full rows and empty lines instead of leaving
/// gaps. Shared by selection painting and `selection_bounds_for_range`.
fn selection_rectangles(
    range: &Range<usize>,
    lines: &[ShapedLine],
    line_height: Pixels,
    origin: Point<Pixels>,
    newline_width: Pixels,
) -> Vec<Bounds<Pixels>> {
    let mut rectangles = Vec::new();
    let mut line_start = 0usize;
    for (index, line) in lines.iter().enumerate() {
        let line_len = line.text.len();
        let line_end = line_start + line_len;
        let top = origin.y + line_height * index as f32;
        let bottom = top + line_height;

        let selected_start = range.start.max(line_start).min(line_end);
        let selected_end = range.end.min(line_end).max(selected_start);
        if selected_start < selected_end {
            let left = origin.x + line.x_for_index(selected_start - line_start);
            let right = origin.x + line.x_for_index(selected_end - line_start);
            rectangles.push(Bounds::from_corners(point(left, top), point(right, bottom)));
        }

        // The newline byte itself is not part of the shaped line. Paint it
        // when the selection reaches past the end of this line, including
        // empty lines and the caret sitting exactly at the end of the text.
        if index + 1 < lines.len() && range.end > line_end && range.start <= line_end {
            let x = origin.x + line.x_for_index(line_len);
            rectangles.push(Bounds::from_corners(
                point(x, top),
                point(x + newline_width, bottom),
            ));
        }

        line_start = line_end + 1;
    }
    rectangles
}

fn cursor_line_and_offset(content: &str, cursor: usize) -> (usize, usize) {
    let mut line_index = 0;
    let mut line_start = 0;
    for (i, ch) in content.char_indices() {
        if i >= cursor {
            break;
        }
        if ch == '\n' {
            line_index += 1;
            line_start = i + 1;
        }
    }
    (line_index, cursor - line_start)
}

macro_rules! on_editor_action {
    ($element:expr, $editor:expr, $action:ty, $method:ident) => {{
        let editor = $editor.clone();
        $element.on_action(move |action: &$action, window, cx| {
            editor.update(cx, |editor, cx| editor.$method(action, window, cx))
        })
    }};
}

pub fn standard_actions<E: InteractiveElement>(editor: Entity<Editor>) -> impl FnOnce(E) -> E {
    move |element| {
        let element = on_editor_action!(element, editor, Left, left);
        let element = on_editor_action!(element, editor, Right, right);
        let element = on_editor_action!(element, editor, Up, up);
        let element = on_editor_action!(element, editor, Down, down);
        let element = on_editor_action!(element, editor, Home, home);
        let element = on_editor_action!(element, editor, End, end);
        let element = on_editor_action!(element, editor, Backspace, backspace);
        let element = on_editor_action!(element, editor, Delete, delete);
        let element = on_editor_action!(element, editor, Paste, paste);
        let element = on_editor_action!(element, editor, SelectLeft, select_left);
        let element = on_editor_action!(element, editor, SelectRight, select_right);
        let element = on_editor_action!(element, editor, SelectUp, select_up);
        let element = on_editor_action!(element, editor, SelectDown, select_down);
        let element = on_editor_action!(element, editor, SelectHome, select_home);
        let element = on_editor_action!(element, editor, SelectEnd, select_end);
        let element = on_editor_action!(element, editor, DocumentHome, document_home);
        let element = on_editor_action!(element, editor, DocumentEnd, document_end);
        let element = on_editor_action!(element, editor, SelectDocumentHome, select_document_home);
        let element = on_editor_action!(element, editor, SelectDocumentEnd, select_document_end);
        let element = on_editor_action!(element, editor, SelectAll, select_all);
        let element = on_editor_action!(element, editor, Copy, copy);
        let element = on_editor_action!(element, editor, Cut, cut);
        let element = on_editor_action!(element, editor, Undo, undo);
        let element = on_editor_action!(element, editor, Redo, redo);

        element
            .on_mouse_down(MouseButton::Left, {
                let editor = editor.clone();
                move |event, window, cx| {
                    editor.update(cx, |editor, cx| editor.on_mouse_down(event, window, cx))
                }
            })
            .on_mouse_move({
                let editor = editor.clone();
                move |event, window, cx| {
                    editor.update(cx, |editor, cx| editor.on_mouse_move(event, window, cx))
                }
            })
            .on_mouse_up(MouseButton::Left, {
                let editor = editor.clone();
                move |event, window, cx| {
                    editor.update(cx, |editor, cx| editor.on_mouse_up(event, window, cx))
                }
            })
            .on_mouse_up_out(MouseButton::Left, {
                let editor = editor.clone();
                move |event, window, cx| {
                    editor.update(cx, |editor, cx| editor.on_mouse_up(event, window, cx))
                }
            })
    }
}

/// Register the text-editor key bindings. `main.rs` must call this once after
/// its own `bind_keys(cx)` call. The bindings are scoped to the `TextInput`
/// key context used by every editor wrapper, so plain Up/Down here do not
/// hijack the diff's `DiffLineSelection` bindings.
///
/// Existing `crate::Paste` bindings are kept by re-binding the same action in
/// the editor context (so Ctrl/Cmd+V works even without the global binding).
#[allow(dead_code)] // Called by main.rs once the integration hook is wired up.
pub fn bind_text_editor_keys(cx: &mut App) {
    cx.bind_keys([
        KeyBinding::new("up", Up, Some(TEXT_INPUT_CONTEXT)),
        KeyBinding::new("down", Down, Some(TEXT_INPUT_CONTEXT)),
        KeyBinding::new("shift-left", SelectLeft, Some(TEXT_INPUT_CONTEXT)),
        KeyBinding::new("shift-right", SelectRight, Some(TEXT_INPUT_CONTEXT)),
        KeyBinding::new("shift-up", SelectUp, Some(TEXT_INPUT_CONTEXT)),
        KeyBinding::new("shift-down", SelectDown, Some(TEXT_INPUT_CONTEXT)),
        KeyBinding::new("shift-home", SelectHome, Some(TEXT_INPUT_CONTEXT)),
        KeyBinding::new("shift-end", SelectEnd, Some(TEXT_INPUT_CONTEXT)),
        KeyBinding::new("ctrl-home", DocumentHome, Some(TEXT_INPUT_CONTEXT)),
        KeyBinding::new("cmd-home", DocumentHome, Some(TEXT_INPUT_CONTEXT)),
        KeyBinding::new("ctrl-end", DocumentEnd, Some(TEXT_INPUT_CONTEXT)),
        KeyBinding::new("cmd-end", DocumentEnd, Some(TEXT_INPUT_CONTEXT)),
        KeyBinding::new(
            "ctrl-shift-home",
            SelectDocumentHome,
            Some(TEXT_INPUT_CONTEXT),
        ),
        KeyBinding::new(
            "cmd-shift-home",
            SelectDocumentHome,
            Some(TEXT_INPUT_CONTEXT),
        ),
        KeyBinding::new(
            "ctrl-shift-end",
            SelectDocumentEnd,
            Some(TEXT_INPUT_CONTEXT),
        ),
        KeyBinding::new("cmd-shift-end", SelectDocumentEnd, Some(TEXT_INPUT_CONTEXT)),
        KeyBinding::new("ctrl-a", SelectAll, Some(TEXT_INPUT_CONTEXT)),
        KeyBinding::new("cmd-a", SelectAll, Some(TEXT_INPUT_CONTEXT)),
        KeyBinding::new("ctrl-c", Copy, Some(TEXT_INPUT_CONTEXT)),
        KeyBinding::new("cmd-c", Copy, Some(TEXT_INPUT_CONTEXT)),
        KeyBinding::new("ctrl-x", Cut, Some(TEXT_INPUT_CONTEXT)),
        KeyBinding::new("cmd-x", Cut, Some(TEXT_INPUT_CONTEXT)),
        KeyBinding::new("ctrl-v", Paste, Some(TEXT_INPUT_CONTEXT)),
        KeyBinding::new("cmd-v", Paste, Some(TEXT_INPUT_CONTEXT)),
        KeyBinding::new("ctrl-z", Undo, Some(TEXT_INPUT_CONTEXT)),
        KeyBinding::new("cmd-z", Undo, Some(TEXT_INPUT_CONTEXT)),
        KeyBinding::new("ctrl-shift-z", Redo, Some(TEXT_INPUT_CONTEXT)),
        KeyBinding::new("cmd-shift-z", Redo, Some(TEXT_INPUT_CONTEXT)),
        KeyBinding::new("ctrl-y", Redo, Some(TEXT_INPUT_CONTEXT)),
    ]);
}

#[cfg(test)]
mod tests {
    use super::*;
    use gpui::{Modifiers, TestAppContext, div};

    #[test]
    fn single_line_input_replaces_line_breaks() {
        assert_eq!(single_line("C:\\repo\r\nname\n"), "C:\\repo  name ");
    }

    #[test]
    fn grapheme_boundaries_move_over_unicode() {
        let content = "a你👩‍💻b";
        let start = next_boundary(content, 0);
        assert_eq!(&content[start..start + "你".len()], "你");
        assert_eq!(previous_boundary(content, content.len()), content.len() - 1);
    }

    #[test]
    fn selection_moves_and_extends_by_grapheme() {
        let content = "a👩‍💻b";
        let emoji_end = "a👩‍💻".len();
        assert_eq!(content.len(), emoji_end + 1);

        let moved = move_right(content, Selection::collapsed(0));
        assert_eq!(moved.caret, 1);
        let selected = select_right(content, moved);
        assert_eq!(selected.range(), Some(1..emoji_end));
        assert_eq!(selected.anchor, Some(1));
        let selected = select_right(content, selected);
        assert_eq!(selected.range(), Some(1..content.len()));
        assert_eq!(extract_selection(content, selected), Some("👩‍💻b"));

        // Plain Left/Right collapse to the selection edges without moving.
        let collapsed = move_left(content, selected);
        assert_eq!(collapsed.caret, 1);
        assert_eq!(collapsed.anchor, None);
        let collapsed = move_right(content, selected);
        assert_eq!(collapsed.caret, content.len());
        assert_eq!(collapsed.anchor, None);

        // Extending backwards moves the caret and keeps the anchor fixed.
        let backwards = select_left(content, Selection::collapsed(emoji_end));
        assert_eq!(backwards.anchor, Some(emoji_end));
        assert_eq!(backwards.caret, 1);
        assert_eq!(backwards.range(), Some(1..emoji_end));
        assert_eq!(extract_selection(content, backwards), Some("👩‍💻"));
        let backwards = select_left(content, backwards);
        assert_eq!(backwards.range(), Some(0..emoji_end));
        assert_eq!(extract_selection(content, backwards), Some("a👩‍💻"));
        // Crossing the anchor flips which side is fixed, not the range.
        let forwards = select_right(content, backwards);
        assert_eq!(forwards.anchor, Some(emoji_end));
        assert_eq!(forwards.range(), Some(1..emoji_end));
    }

    #[test]
    fn selection_extension_crosses_newlines() {
        let content = "ab\ncd";
        let mut selection = Selection::collapsed(0);
        for _ in 0..3 {
            selection = select_right(content, selection);
        }
        assert_eq!(selection.range(), Some(0..3));
        assert_eq!(extract_selection(content, selection), Some("ab\n"));
        selection = select_right(content, selection);
        selection = select_right(content, selection);
        assert_eq!(selection.range(), Some(0..content.len()));
        assert_eq!(extract_selection(content, selection), Some("ab\ncd"));
        let shrunk = select_left(content, selection);
        assert_eq!(shrunk.range(), Some(0..content.len() - 1));
        assert_eq!(extract_selection(content, shrunk), Some("ab\nc"));
        assert_eq!(select_all(content).range(), Some(0..content.len()));
    }

    #[test]
    fn home_end_are_scoped_to_the_current_line() {
        let content = "one\n二二\nthree";
        let third_line = content.rfind("three").unwrap();
        let second_line = content.find("二二").unwrap();
        assert_eq!(third_line, 11);
        assert_eq!(second_line, 4);
        assert_eq!(content.len(), third_line + "three".len());

        // Home/End only move within the caret's line, not the document.
        let home = move_home(content, Selection::collapsed(content.len()));
        assert_eq!(home.caret, third_line);
        let home = move_home(content, Selection::collapsed(second_line + 1));
        assert_eq!(home.caret, second_line);
        let end = move_end(content, Selection::collapsed(second_line));
        assert_eq!(end.caret, second_line + "二二".len());
        assert_eq!(&content[end.caret..end.caret + 1], "\n");

        // Home/End collapse an existing selection and ignore the anchor.
        let selection = Selection {
            caret: content.len(),
            anchor: Some(0),
            preferred_column: None,
        };
        let collapsed = move_end(content, selection);
        assert_eq!(collapsed.caret, content.len());
        assert_eq!(collapsed.anchor, None);
        let collapsed = move_home(content, selection);
        assert_eq!(collapsed.caret, third_line);
        assert_eq!(collapsed.anchor, None);

        // Shift+Home/End extend toward the line boundary and keep the anchor.
        let start = content.find("hree").unwrap();
        let selected = select_home(content, Selection::collapsed(start));
        assert_eq!(selected.range(), Some(third_line..start));
        let selected = select_end(content, Selection::collapsed(start));
        assert_eq!(selected.range(), Some(start..content.len()));
        let reverse = Selection {
            caret: start,
            anchor: Some(content.len()),
            preferred_column: None,
        };
        assert_eq!(
            select_home(content, reverse).range(),
            Some(third_line..content.len())
        );

        // CRLF content: End stops before `\r`, Home starts after `\n`.
        let crlf = "ab\r\ncd";
        assert_eq!(move_end(crlf, Selection::collapsed(0)).caret, 2);
        assert_eq!(move_home(crlf, Selection::collapsed(crlf.len())).caret, 4);
        let down = move_down(crlf, Selection::collapsed(1));
        assert_eq!(down.caret, 5);
    }

    #[test]
    fn vertical_movement_preserves_the_preferred_column() {
        let content = "abcdef\nxy\nabcdef\nxy";
        let mut selection = Selection::collapsed(5);
        selection = move_down(content, selection);
        assert_eq!(selection.caret, 9, "short line clamps to its end");
        assert_eq!(selection.preferred_column, Some(5));
        selection = move_down(content, selection);
        assert_eq!(selection.caret, 15, "original column is restored");
        selection = move_down(content, selection);
        assert_eq!(selection.caret, content.len());
        selection = move_up(content, selection);
        assert_eq!(selection.caret, 15);
        selection = move_up(content, selection);
        assert_eq!(selection.caret, 9);
        selection = move_up(content, selection);
        assert_eq!(selection.caret, 5);

        // Moving up on the first line and down on the last line clamp safely.
        let top = move_up(content, Selection::collapsed(3));
        assert_eq!(top.caret, 3);
        let bottom = move_down(content, Selection::collapsed(content.len() - 1));
        assert_eq!(bottom.caret, content.len() - 1);

        // Columns are grapheme columns, not UTF-16 or byte columns.
        let unicode = "a👩‍💻b\n你c\nd";
        let after_emoji = "a👩‍💻".len();
        let line_two = unicode.find("你c").unwrap();
        let mut selection = move_down(unicode, Selection::collapsed(after_emoji));
        assert_eq!(selection.caret, line_two + "你c".len());
        assert_eq!(selection.preferred_column, Some(2));
        selection = move_down(unicode, selection);
        assert_eq!(selection.caret, unicode.len());
        selection = move_up(unicode, selection);
        assert_eq!(selection.caret, line_two + "你c".len());
    }

    #[test]
    fn plain_vertical_arrows_collapse_selection_then_move() {
        let content = "abcd\nefgh\nijkl";
        let selection = Selection {
            caret: content.find("efgh").unwrap() + 1,
            anchor: Some(1),
            preferred_column: None,
        };
        assert_eq!(selection.range(), Some(1..6));
        let up = move_up(content, selection);
        assert_eq!(up.caret, 1, "Up starts from the top edge of the selection");
        assert_eq!(up.anchor, None);
        let down = move_down(content, selection);
        assert_eq!(down.caret, 11, "Down starts from the bottom edge");
        assert_eq!(down.anchor, None);
        assert_eq!(&content[down.caret..down.caret + 2], "jk");
    }

    #[test]
    fn shift_vertical_extension_keeps_anchor_and_column() {
        let content = "abcd\nab\nabcd";
        let line_two = content.rfind("abcd").unwrap();
        let mut selection = select_down(content, Selection::collapsed(3));
        assert_eq!(selection.anchor, Some(3));
        assert_eq!(selection.caret, 7);
        assert_eq!(selection.preferred_column, Some(3));
        assert_eq!(selection.range(), Some(3..7));
        assert_eq!(extract_selection(content, selection), Some("d\nab"));

        selection = select_down(content, selection);
        assert_eq!(selection.anchor, Some(3));
        assert_eq!(selection.caret, line_two + 3);
        assert_eq!(selection.range(), Some(3..line_two + 3));
        selection = select_up(content, selection);
        assert_eq!(selection.range(), Some(3..7));
        selection = select_up(content, selection);
        assert_eq!(selection.range(), None, "back at the anchor");
        assert_eq!(selection.caret, 3);
        assert_eq!(selection.preferred_column, Some(3));

        // Shift+Home/End adjust the moving edge and keep the anchor.
        let content = "one\ntwo";
        let middle = content.len() - 1;
        let selected = select_home(content, Selection::collapsed(middle));
        assert_eq!(selected.range(), Some(4..middle));
        let selected = select_end(content, Selection::collapsed(middle));
        assert_eq!(selected.range(), Some(middle..content.len()));
    }

    #[test]
    fn editing_replaces_selection_and_respects_graphemes() {
        let content = "hello world";
        let selection = Selection::between(0, 5);
        let (replaced, after) = insert_text(content, selection, "hi", false);
        assert_eq!(replaced, "hi world");
        assert_eq!(after, Selection::collapsed(2));

        let emoji = "a👩‍💻b";
        let emoji_start = 1;
        let emoji_end = "a👩‍💻".len();
        let selection = Selection::between(emoji_start, emoji_end);
        let (replaced, after) = insert_text(emoji, selection, "你", false);
        assert_eq!(replaced, "a你b");
        assert_eq!(after.caret, "a你".len());

        let (backspaced, after) = backspace_text(emoji, Selection::collapsed(emoji_end)).unwrap();
        assert_eq!(backspaced, "ab");
        assert_eq!(after.caret, 1);
        assert_eq!(backspace_text(emoji, Selection::collapsed(0)), None);

        let (deleted, after) = delete_text(emoji, Selection::collapsed(0)).unwrap();
        assert_eq!(deleted, "👩‍💻b");
        assert_eq!(after.caret, 0);
        assert_eq!(delete_text(emoji, Selection::collapsed(emoji.len())), None);

        // Backspace/Delete remove the whole selection when one is present.
        let (backspaced, after) = backspace_text(emoji, Selection::between(1, emoji_end)).unwrap();
        assert_eq!(backspaced, "ab");
        assert_eq!(after.caret, 1);
        let (deleted, after) = delete_text(emoji, Selection::between(0, 1)).unwrap();
        assert_eq!(deleted, "👩‍💻b");
        assert_eq!(after.caret, 0);
    }

    #[test]
    fn multi_line_input_normalizes_and_flattens_for_single_line() {
        let content = "repo name";
        let flattened = single_line("C:\\a\r\nb\n");
        assert_eq!(flattened, "C:\\a  b ");
        let (single, after) = insert_text(content, Selection::between(0, 4), "C:\\a\r\nb\n", true);
        assert_eq!(single, format!("{flattened} name"));
        assert_eq!(after.caret, flattened.len());
        assert!(!single.contains('\r') && !single.contains('\n'));

        let normalized = "X\nY\nZ\nQ";
        let (multi, after) = insert_text("ab\ncd", Selection::collapsed(2), "X\nY\r\nZ\rQ", false);
        assert_eq!(multi, format!("ab{normalized}\ncd"));
        assert_eq!(after.caret, 2 + normalized.len());

        // Plain typing (no selection) inserts at the caret.
        let (typed, after) = insert_text("a你b", Selection::collapsed(4), "🙂", false);
        assert_eq!(typed, "a你🙂b");
        assert_eq!(after.caret, 4 + "🙂".len());
    }

    #[test]
    fn copy_and_cut_extract_unicode_and_multiline_text() {
        let content = "a👩‍💻\n二b";
        let all = Selection::between(1, content.len());
        assert_eq!(extract_selection(content, all), Some("👩‍💻\n二b"));
        assert_eq!(extract_selection(content, Selection::collapsed(1)), None);
        assert_eq!(cut_text(content, Selection::collapsed(1)), None);

        let (removed, remaining, after) = cut_text(content, all).unwrap();
        assert_eq!(removed, "👩‍💻\n二b");
        assert_eq!(remaining, "a");
        assert_eq!(after.caret, 1);
        assert_eq!(after.anchor, None);

        let (removed, remaining, after) =
            cut_text("one\n二二\nthree", Selection::between(4, 10)).unwrap();
        assert_eq!(removed, "二二");
        assert_eq!(remaining, "one\n\nthree");
        assert_eq!(after.caret, 4);

        // Selecting to the end of the document includes the last line fully.
        let content = "ab\ncd";
        let all = Selection::between(0, content.len());
        let (removed, remaining, after) = cut_text(content, all).unwrap();
        assert_eq!(removed, "ab\ncd");
        assert_eq!(remaining, "");
        assert_eq!(after.caret, 0);
    }

    #[test]
    fn history_undo_redo_restores_selection_and_new_edits_clear_redo() {
        let before = Snapshot {
            text: "alpha".into(),
            cursor: 5,
            anchor: Some(1),
        };
        let after = Snapshot {
            text: "alpha beta".into(),
            cursor: 10,
            anchor: None,
        };
        let mut history = History::default();
        history.record(before.clone());

        let undone = history.undo(after.clone()).unwrap();
        assert_eq!(undone, before, "text, caret and anchor are restored");
        assert_eq!(history.undo(after.clone()), None, "empty undo is a no-op");
        assert!(history.can_redo());

        let redone = history.redo(before.clone()).unwrap();
        assert_eq!(redone, after);
        assert_eq!(history.redo(before.clone()), None);

        // A new edit after undo clears the redo stack.
        let _ = history.undo(after.clone()).unwrap();
        assert!(history.can_redo());
        history.record(Snapshot {
            text: "alpha beta gamma".into(),
            cursor: 0,
            anchor: None,
        });
        assert!(!history.can_redo());
        assert_eq!(history.redo(after.clone()), None);

        // An external programmatic change clears both stacks.
        history.clear();
        assert!(history.undo(after).is_none());
        assert!(!history.can_redo());
    }

    #[test]
    fn history_is_bounded_deterministically() {
        let mut history = History::default();
        for index in 0..MAX_UNDO_DEPTH + 10 {
            history.record(Snapshot {
                text: index.to_string(),
                cursor: 0,
                anchor: None,
            });
        }
        let current = Snapshot {
            text: "current".into(),
            cursor: 0,
            anchor: None,
        };
        let mut undone = 0;
        while history.undo(current.clone()).is_some() {
            undone += 1;
        }
        assert_eq!(undone, MAX_UNDO_DEPTH);
    }

    #[test]
    fn line_spans_handle_trailing_and_empty_lines() {
        assert_eq!(line_spans(""), vec![LineSpan { start: 0, end: 0 }]);
        assert_eq!(
            line_spans("a\n"),
            vec![LineSpan { start: 0, end: 1 }, LineSpan { start: 2, end: 2 }]
        );
        assert_eq!(
            line_spans("a\r\nb\nc"),
            vec![
                LineSpan { start: 0, end: 1 },
                LineSpan { start: 3, end: 4 },
                LineSpan { start: 5, end: 6 }
            ]
        );
        assert_eq!(line_index_for_offset("a\nb", 0), 0);
        assert_eq!(line_index_for_offset("a\nb", 2), 1);
        assert_eq!(line_index_for_offset("a\n", 2), 1);
        // Clicking beyond the end clamps to the last line.
        let span = current_line_span("a\nb", 99);
        assert_eq!(span, LineSpan { start: 2, end: 3 });
    }

    #[test]
    fn utf16_conversions_cover_emoji_and_chinese() {
        let content = "a🙂漢";
        assert_eq!(offset_to_utf16(content, 0), 0);
        assert_eq!(offset_to_utf16(content, 1), 1);
        assert_eq!(offset_to_utf16(content, 1 + "🙂".len()), 3);
        assert_eq!(offset_to_utf16(content, content.len()), 4);
        assert_eq!(offset_from_utf16(content, 3), 1 + "🙂".len());
        assert_eq!(offset_from_utf16(content, 4), content.len());
        assert_eq!(offset_to_utf16(content, usize::MAX), 4);

        // Malformed UTF-16 and byte ranges are clamped to valid boundaries.
        let range = range_from_utf16_clamped(content, &(2..99));
        assert_eq!(range, 1 + "🙂".len()..content.len());
        #[allow(clippy::reversed_empty_ranges)]
        {
            assert_eq!(clamp_range(content, 99..0), 0..content.len());
        }
        assert_eq!(clamp_range(content, 2..2), 1..1, "mid-emoji start backs up");
    }

    #[gpui::test]
    fn editor_selection_input_and_history_work_through_the_entity(cx: &mut TestAppContext) {
        let value = cx.update(|cx| cx.new(|_| String::new()));
        let (editor, cx) =
            cx.add_window_view(|window, cx| Editor::over(value.clone(), false, "", window, cx));
        let emoji_end = "a👩‍💻".len();

        // A platform text replacement lands after the Unicode text.
        editor.update_in(cx, |editor, window, cx| {
            editor.replace_text_in_range(None, "a👩‍💻b", window, cx);
        });
        assert_eq!(value.read_with(cx, |value, _| value.clone()), "a👩‍💻b");
        assert_eq!(
            editor.read_with(cx, |editor, _| (editor.cursor, editor.anchor)),
            ("a👩‍💻b".len(), None)
        );

        // The emoji selection round-trips through UTF-16 and selected_text_range
        // reflects it, including the caret direction. The ZWJ emoji is five
        // UTF-16 units: two surrogate pairs around one ZWJ.
        editor.update_in(cx, |editor, window, cx| {
            editor.set_selected_text_range(1..6, window, cx);
        });
        let selection = editor.update_in(cx, |editor, window, cx| {
            editor.selected_text_range(false, window, cx).unwrap()
        });
        assert_eq!(selection.range, 1..6);
        assert!(!selection.reversed);
        assert_eq!(
            editor.read_with(cx, |editor, cx| editor.selected_text(cx)),
            Some("👩‍💻".to_string())
        );

        // Replacement without an explicit range respects the active selection.
        editor.update_in(cx, |editor, window, cx| {
            editor.replace_text_in_range(None, "你", window, cx);
        });
        assert_eq!(value.read_with(cx, |value, _| value.clone()), "a你b");
        assert_eq!(
            editor.read_with(cx, |editor, _| (editor.cursor, editor.anchor)),
            ("a你".len(), None)
        );

        // Undo restores the text, caret and selection from before the edit.
        editor.update_in(cx, |editor, window, cx| editor.undo(&Undo, window, cx));
        assert_eq!(value.read_with(cx, |value, _| value.clone()), "a👩‍💻b");
        assert_eq!(
            editor.read_with(cx, |editor, _| (editor.cursor, editor.anchor)),
            (emoji_end, Some(1))
        );
        let restored = editor.update_in(cx, |editor, window, cx| {
            editor.selected_text_range(false, window, cx).unwrap()
        });
        assert_eq!(restored.range, 1..6);

        // Redo restores the replacement and its collapsed caret.
        editor.update_in(cx, |editor, window, cx| editor.redo(&Redo, window, cx));
        assert_eq!(value.read_with(cx, |value, _| value.clone()), "a你b");
        assert_eq!(
            editor.read_with(cx, |editor, _| (editor.cursor, editor.anchor)),
            ("a你".len(), None)
        );

        // An external programmatic edit clears history and selection, so
        // undo/redo cannot resurrect unrelated prior content.
        value.update(cx, |value, cx| {
            *value = "external".to_string();
            cx.notify();
        });
        cx.run_until_parked();
        assert_eq!(editor.read_with(cx, |editor, _| editor.anchor), None);
        editor.update_in(cx, |editor, window, cx| editor.undo(&Undo, window, cx));
        editor.update_in(cx, |editor, window, cx| editor.redo(&Redo, window, cx));
        assert_eq!(value.read_with(cx, |value, _| value.clone()), "external");
    }

    #[gpui::test]
    fn marked_composition_text_renders_with_underline_runs_via_gpui(cx: &mut TestAppContext) {
        let value = cx.update(|cx| cx.new(|_| String::from("ab")));
        let (editor, cx) =
            cx.add_window_view(|window, cx| Editor::over(value.clone(), false, "", window, cx));
        cx.run_until_parked();

        editor.update_in(cx, |editor, window, cx| {
            editor.replace_and_mark_text_in_range(None, "你", Some(0..1), window, cx);
        });
        assert_eq!(value.read_with(cx, |value, _| value.clone()), "你ab");
        assert_eq!(
            editor.read_with(cx, |editor, _| (editor.marked_range.clone(), editor.cursor)),
            (Some(0.."你".len()), "你".len())
        );
        // Force prepaint/shaping with a marked range that splits the first line
        // into an underlined and an unstyled TextRun.
        cx.update(|window, _| window.refresh());
        cx.run_until_parked();

        editor.update_in(cx, |editor, window, cx| editor.unmark_text(window, cx));
        assert_eq!(
            editor.read_with(cx, |editor, _| editor.marked_range.clone()),
            None
        );
        cx.update(|window, _| window.refresh());
        cx.run_until_parked();
    }

    /// Mirrors how main.rs wraps an editor: key context + tracked focus +
    /// `standard_actions` on a surrounding element.
    struct EditorHarness {
        editor: Entity<Editor>,
    }

    impl gpui::Render for EditorHarness {
        fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
            let focus_handle = self.editor.read(cx).focus_handle.clone();
            div()
                .id("text-editor-test-harness")
                .debug_selector(|| "text-editor-test-harness".into())
                .key_context("TextInput")
                .track_focus(&focus_handle)
                .w(px(240.))
                .map(standard_actions(self.editor.clone()))
                .child(self.editor.clone())
        }
    }

    #[gpui::test]
    fn mouse_and_keyboard_selection_use_the_public_hooks(cx: &mut TestAppContext) {
        cx.update(bind_text_editor_keys);
        let value = cx.update(|cx| cx.new(|_| String::from("abc\ndef")));
        let editor_value = value.clone();
        let (harness, cx) = cx.add_window_view(|window, cx| {
            let editor = cx.new(|cx| Editor::over(editor_value, false, "", window, cx));
            EditorHarness { editor }
        });
        let editor = harness.read_with(cx, |harness, _| harness.editor.clone());
        cx.run_until_parked();

        let bounds = cx
            .debug_bounds("text-editor-test-harness")
            .expect("the editor harness was painted");
        let line_height = cx.update(|window, _| window.line_height());

        // Mouse click on the second line places the caret at that line's start.
        let second_line_start = point(bounds.left() + px(1.), bounds.top() + line_height * 1.5);
        cx.simulate_click(second_line_start, Modifiers::none());
        cx.run_until_parked();
        assert_eq!(
            editor.read_with(cx, |editor, _| (editor.cursor, editor.anchor)),
            (4, None)
        );

        // Shift+Left is bound to SelectLeft in the TextInput context and extends
        // the selection backwards through the newline while keeping the anchor.
        cx.simulate_keystrokes("shift-left");
        cx.run_until_parked();
        assert_eq!(
            editor.read_with(cx, |editor, _| (
                editor.cursor,
                editor.anchor,
                editor.selection()
            )),
            (3, Some(4), Some(3..4))
        );
        cx.simulate_keystrokes("shift-left");
        cx.run_until_parked();
        assert_eq!(
            editor.read_with(cx, |editor, _| (
                editor.cursor,
                editor.anchor,
                editor.selection()
            )),
            (2, Some(4), Some(2..4))
        );

        // Ctrl+C, Ctrl+X, Ctrl+Z and Ctrl+V use the real GPUI clipboard and the
        // editor's history through the bindings registered by the hook.
        cx.simulate_keystrokes("ctrl-c");
        assert_eq!(
            cx.read_from_clipboard()
                .and_then(|item| item.text())
                .as_deref(),
            Some("c\n")
        );
        cx.simulate_keystrokes("ctrl-x");
        cx.run_until_parked();
        assert_eq!(value.read_with(cx, |value, _| value.clone()), "abdef");

        cx.simulate_keystrokes("ctrl-z");
        cx.run_until_parked();
        assert_eq!(value.read_with(cx, |value, _| value.clone()), "abc\ndef");
        assert_eq!(
            editor.read_with(cx, |editor, _| (editor.cursor, editor.anchor)),
            (2, Some(4))
        );

        // Paste replaces the restored selection with the clipboard text. The
        // text happens to be identical, but the selection must still collapse
        // after the replacement.
        cx.simulate_keystrokes("ctrl-v");
        cx.run_until_parked();
        assert_eq!(value.read_with(cx, |value, _| value.clone()), "abc\ndef");
        assert_eq!(
            editor.read_with(cx, |editor, _| (editor.cursor, editor.anchor)),
            (4, None)
        );

        // Shift+click extends from the current caret to the clicked line end.
        let first_line_end = point(bounds.right() - px(1.), bounds.top() + line_height * 0.5);
        cx.simulate_click(first_line_end, Modifiers::shift());
        cx.run_until_parked();
        assert_eq!(
            editor.read_with(cx, |editor, _| (
                editor.cursor,
                editor.anchor,
                editor.selection()
            )),
            (3, Some(4), Some(3..4))
        );
        assert_eq!(
            editor.read_with(cx, |editor, cx| editor.selected_text(cx)),
            Some("\n".to_string())
        );
        assert_eq!(value.read_with(cx, |value, _| value.clone()), "abc\ndef");
    }

    #[test]
    fn double_click_selects_unicode_words_and_prefers_a_word_at_boundary() {
        let content = "Hello, 世界 world";
        let hello_end = "Hello".len();
        let hello = word_selection_at(content, 2);
        assert_eq!(hello.range(), Some(0..hello_end));
        assert_eq!(extract_selection(content, hello), Some("Hello"));
        assert_eq!(
            word_selection_at(content, hello_end).range(),
            Some(0..hello_end),
            "a boundary at the end of a word keeps that word selected"
        );

        let world_start = content.find("world").expect("world in fixture");
        assert_eq!(
            word_selection_at(content, world_start + 2).range(),
            Some(world_start..world_start + "world".len())
        );

        let cjk_start = content.find("世界").expect("CJK word in fixture");
        let cjk = word_selection_at(content, cjk_start + "世".len());
        let range = cjk
            .range()
            .expect("double-click selects a Unicode word segment");
        assert!(range.start <= cjk_start);
        assert!(range.end >= cjk_start + "世".len());
        assert_eq!(
            extract_selection(content, cjk),
            Some(&content[range]),
            "the selection must stay on UTF-8 boundaries"
        );

        assert_eq!(word_selection_at("", 0).range(), None);
        assert_eq!(word_selection_at("a", 1).range(), Some(0..1));
    }

    #[test]
    fn triple_click_selects_the_whole_line_including_its_terminator() {
        let content = "one\n二二\r\nthree";
        let first = line_selection_at(content, 1);
        assert_eq!(first.range(), Some(0..4));
        assert_eq!(extract_selection(content, first), Some("one\n"));

        let second_start = content.find("二二").expect("second line");
        let second = line_selection_at(content, second_start + 1);
        assert_eq!(
            second.range(),
            Some(second_start..second_start + "二二\r\n".len())
        );
        assert_eq!(extract_selection(content, second), Some("二二\r\n"));

        let third_start = content.find("three").expect("last line");
        let third = line_selection_at(content, third_start + 1);
        assert_eq!(third.range(), Some(third_start..content.len()));
        assert_eq!(extract_selection(content, third), Some("three"));
    }

    #[test]
    fn document_home_and_end_move_or_extend_to_content_edges() {
        let content = "one\ntwo";
        let middle = Selection::collapsed(5);
        assert_eq!(move_document_home(content, middle).caret, 0);
        assert_eq!(move_document_home(content, middle).anchor, None);
        assert_eq!(move_document_end(content, middle).caret, content.len());
        assert_eq!(move_document_end(content, middle).anchor, None);

        let selected = select_document_home(content, middle);
        assert_eq!(selected.range(), Some(0..5));
        assert_eq!(selected.anchor, Some(5));
        let selected = select_document_end(content, middle);
        assert_eq!(selected.range(), Some(5..content.len()));
        assert_eq!(selected.anchor, Some(5));
    }

    #[gpui::test]
    fn multi_click_and_document_navigation_use_public_hooks(cx: &mut TestAppContext) {
        cx.update(bind_text_editor_keys);
        let value = cx.update(|cx| cx.new(|_| String::from("abc def\nghi jkl\nmno")));
        let editor_value = value.clone();
        let (harness, cx) = cx.add_window_view(|window, cx| {
            let editor = cx.new(|cx| Editor::over(editor_value, false, "", window, cx));
            EditorHarness { editor }
        });
        let editor = harness.read_with(cx, |harness, _| harness.editor.clone());
        cx.run_until_parked();
        let content = value.read_with(cx, |value, _| value.clone());
        let bounds = cx
            .debug_bounds("text-editor-test-harness")
            .expect("the editor harness was painted");
        let line_height = cx.update(|window, _| window.line_height());
        let position = point(bounds.left() + px(1.), bounds.top() + line_height * 0.5);

        cx.simulate_event(MouseDownEvent {
            position,
            modifiers: Modifiers::none(),
            button: MouseButton::Left,
            click_count: 2,
            first_mouse: false,
        });
        cx.simulate_event(MouseUpEvent {
            position,
            modifiers: Modifiers::none(),
            button: MouseButton::Left,
            click_count: 2,
        });
        cx.run_until_parked();
        assert_eq!(
            editor.read_with(cx, |editor, cx| editor.selected_text(cx)),
            Some("abc".to_string())
        );

        cx.simulate_event(MouseDownEvent {
            position,
            modifiers: Modifiers::none(),
            button: MouseButton::Left,
            click_count: 3,
            first_mouse: false,
        });
        cx.simulate_event(MouseUpEvent {
            position,
            modifiers: Modifiers::none(),
            button: MouseButton::Left,
            click_count: 3,
        });
        cx.run_until_parked();
        assert_eq!(
            editor.read_with(cx, |editor, cx| editor.selected_text(cx)),
            Some("abc def\n".to_string())
        );

        cx.simulate_keystrokes("ctrl-home");
        cx.run_until_parked();
        assert_eq!(
            editor.read_with(cx, |editor, _| (editor.cursor, editor.anchor)),
            (0, None)
        );
        cx.simulate_keystrokes("ctrl-end");
        cx.run_until_parked();
        assert_eq!(
            editor.read_with(cx, |editor, _| (editor.cursor, editor.anchor)),
            (content.len(), None)
        );
        cx.simulate_keystrokes("ctrl-home");
        cx.simulate_keystrokes("ctrl-shift-end");
        cx.run_until_parked();
        assert_eq!(
            editor.read_with(cx, |editor, cx| editor.selected_text(cx)),
            Some(content.clone())
        );
        assert_eq!(
            editor.read_with(cx, |editor, _| (editor.cursor, editor.anchor)),
            (content.len(), Some(0))
        );
    }

    struct ScrollingEditorHarness {
        editor: Entity<Editor>,
        scroll: ScrollHandle,
    }

    impl gpui::Render for ScrollingEditorHarness {
        fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
            let focus_handle = self.editor.read(cx).focus_handle.clone();
            div()
                .id("scrolling-editor-test-harness")
                .debug_selector(|| "scrolling-editor-test-harness".into())
                .key_context("TextInput")
                .track_focus(&focus_handle)
                .w(px(240.))
                .h(px(54.))
                .overflow_y_scroll()
                .line_height(px(18.))
                .track_scroll(&self.scroll)
                .map(standard_actions(self.editor.clone()))
                .child(self.editor.clone())
        }
    }

    #[gpui::test]
    fn caret_moves_scroll_the_editor_to_keep_the_current_line_visible(cx: &mut TestAppContext) {
        cx.update(bind_text_editor_keys);
        let content = (0..20)
            .map(|index| format!("line-{index:02}"))
            .collect::<Vec<_>>()
            .join("\n");
        let value = cx.update(|cx| cx.new(|_| content.clone()));
        let scroll = ScrollHandle::default();
        let (harness, cx) = cx.add_window_view(|window, cx| {
            let editor = cx.new(|cx| {
                Editor::over(value.clone(), false, "", window, cx)
                    .with_scroll_handle(scroll.clone())
            });
            ScrollingEditorHarness {
                editor,
                scroll: scroll.clone(),
            }
        });
        let editor = harness.read_with(cx, |harness, _| harness.editor.clone());
        let scroll = harness.read_with(cx, |harness, _| harness.scroll.clone());
        cx.run_until_parked();
        assert!(
            scroll.max_offset().y > px(0.),
            "the scrolling harness must have more content than its viewport"
        );

        let bounds = cx
            .debug_bounds("scrolling-editor-test-harness")
            .expect("the scrolling harness was painted");
        cx.simulate_click(bounds.center(), Modifiers::none());
        cx.run_until_parked();
        assert_eq!(scroll.offset().y, px(0.));

        cx.simulate_keystrokes("ctrl-end");
        cx.run_until_parked();
        assert!(
            scroll.offset().y < px(0.),
            "moving to the end must scroll down to the last line"
        );
        assert!(scroll.offset().y >= px(0.) - scroll.max_offset().y);
        let last_line = 19.;
        let line_height = px(18.);
        let line_top = scroll
            .bounds_for_item(0)
            .expect("tracked editor child")
            .top()
            + scroll.offset().y
            + line_height * last_line;
        let viewport = scroll.bounds();
        assert!(line_top >= viewport.top() - px(0.1));
        assert!(line_top + line_height <= viewport.bottom() + px(0.1));
        assert_eq!(
            editor.read_with(cx, |editor, _| editor.cursor),
            content.len()
        );

        cx.simulate_keystrokes("ctrl-home");
        cx.run_until_parked();
        assert_eq!(
            scroll.offset().y,
            px(0.),
            "moving back to the start must bring the first line into view"
        );
        assert_eq!(editor.read_with(cx, |editor, _| editor.cursor), 0);

        cx.simulate_keystrokes("ctrl-end");
        cx.run_until_parked();
        let offset_before_newline = scroll.offset().y;
        editor.update_in(cx, |editor, _window, cx| editor.insert_newline(cx));
        cx.run_until_parked();
        assert_eq!(
            editor.read_with(cx, |editor, _| editor.cursor),
            content.len() + 1,
            "the inserted newline is the new last line"
        );
        assert!(
            scroll.offset().y < offset_before_newline,
            "typing a new final line must keep the caret in view"
        );
    }

    #[test]
    fn marked_text_segments_split_only_the_composing_line_range() {
        assert_eq!(
            marked_line_segments(0, 4, Some(&(2..7))),
            vec![(0..2, false), (2..4, true)]
        );
        assert_eq!(
            marked_line_segments(5, 6, Some(&(2..7))),
            vec![(0..2, true), (2..6, false)]
        );
        assert_eq!(
            marked_line_segments(5, 6, Some(&(2..50))),
            vec![(0..6, true)]
        );
        assert_eq!(
            marked_line_segments(20, 5, Some(&(2..7))),
            vec![(0..5, false)]
        );
        assert_eq!(marked_line_segments(20, 5, None), vec![(0..5, false)]);
        assert_eq!(
            marked_line_segments(0, 0, Some(&(0..0))),
            vec![(0..0, false)]
        );
    }
}
