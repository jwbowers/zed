//! The `:copy` (also called `:t`) and `:move` commands.

use std::ops::RangeInclusive;

use anyhow::{Context as _, Result, anyhow, bail};
use editor::Editor;
use gpui::{Action, Context, Window};
use language::{Bias, Point};
use multi_buffer::{MultiBufferRow, MultiBufferSnapshot, ToPoint as _};
use workspace::notifications::NotifyResultExt as _;

use crate::{
    Vim,
    command::{CommandRange, Position, VimCommand},
};

/// Copies or moves lines to just below a destination line.
#[derive(Clone, Debug, PartialEq, Action)]
#[action(namespace = vim, no_json, no_register)]
pub(crate) struct TransferLines {
    pub(crate) range: Option<CommandRange>,
    pub(crate) destination: String,
    pub(crate) remove_original: bool,
}

pub(crate) fn register(editor: &mut Editor, cx: &mut Context<Vim>) {
    Vim::action(editor, cx, |vim, action: &TransferLines, window, cx| {
        let Some(result) = vim.update_editor(cx, |vim, editor, cx| {
            let mut result = Ok(());
            editor.transact(window, cx, |editor, window, cx| {
                result = action.run(vim, editor, window, cx);
            });
            result
        }) else {
            return;
        };
        if let Some(workspace) = vim.workspace(window, cx) {
            workspace.update(cx, |workspace, cx| {
                result.notify_err(workspace, cx);
            });
        }
    });
}

impl TransferLines {
    fn run(
        &self,
        vim: &Vim,
        editor: &mut Editor,
        window: &mut Window,
        cx: &mut Context<Editor>,
    ) -> Result<()> {
        // A view such as project search shows pieces of many files. Line numbers do not
        // identify one line there, and a move could carry text from one file to another.
        if !editor.buffer().read(cx).is_singleton() {
            bail!("Lines can only be copied or moved in a view of a single file");
        }

        // `:g` puts a cursor on every matching line and runs the command once. Anchors
        // keep each cursor on its line while earlier cursors move text around it.
        let snapshot = editor.buffer().read(cx).snapshot(cx);
        let cursors = if self.range.is_some() {
            vec![*editor.selections.newest_anchor()]
        } else {
            editor.selections.disjoint_anchors().to_vec()
        };
        // Vim restores the column of the cursor after the lines have moved.
        let newest = editor.selections.newest_anchor();
        let column = newest.head().to_point(&snapshot).column;
        // In a selection that runs forward, Zed's cursor is one character past Vim's.
        let start = newest.start.to_point(&snapshot);
        let end = newest.end.to_point(&snapshot);
        let column = if start != end && !newest.reversed {
            column.saturating_sub(1)
        } else {
            column
        };

        for cursor in cursors {
            let snapshot = editor.buffer().read(cx).snapshot(cx);
            // In visual mode, Vim counts from the top of the selection.
            let cursor_line = cursor.start.to_point(&snapshot).row + 1;

            let mut resolve = |position: &Position, last_line: u32| -> Result<u32> {
                let line = match position {
                    Position::Line { row, offset } => i64::from(*row) + i64::from(*offset),
                    Position::CurrentLine { offset } => i64::from(cursor_line) + i64::from(*offset),
                    Position::LastLine { offset } => i64::from(last_line) + i64::from(*offset),
                    Position::Mark { .. } => {
                        i64::from(position.buffer_row(vim, editor, window, cx)?.0) + 1
                    }
                };
                u32::try_from(line)
                    .ok()
                    .filter(|line| *line <= snapshot.max_row().0 + 1)
                    .ok_or_else(|| anyhow!("There is no line {line}"))
            };

            let source = match &self.range {
                Some(range) => {
                    let last_line = line_count(&snapshot);
                    let start = resolve(&range.start, last_line)?.max(1);
                    let end = match &range.end {
                        Some(end) => resolve(end, last_line)?.max(1),
                        None => start,
                    };
                    let (start, end) = (start.min(end), start.max(end));
                    if start > last_line {
                        bail!("Line {start} is the empty row below the end of the file");
                    }
                    start..=end.min(last_line)
                }
                None => cursor_line..=cursor_line,
            };
            // The cursor can be on the empty row that Zed shows below the last line of a
            // file. Only then does that row count as a line.
            let last_line = line_count(&snapshot).max(*source.end());
            // Zed numbers that row, so someone can type its number to mean the end of the
            // file.
            let destination =
                resolve(&parse_destination(&self.destination)?, last_line)?.min(last_line);

            let new_row = self.transfer(source, destination, &snapshot, editor, cx)?;
            let snapshot = editor.buffer().read(cx).snapshot(cx);
            editor.change_selections(Default::default(), window, cx, |selections| {
                let cursor = snapshot.clip_point(Point::new(new_row, column), Bias::Left);
                selections.select_ranges([cursor..cursor]);
            });
        }
        Ok(())
    }

    /// Puts the `source` lines below the line `destination` and returns the row on which
    /// the last of them ends up. Lines are numbered from 1, and a destination of 0 is
    /// above the first line.
    fn transfer(
        &self,
        source: RangeInclusive<u32>,
        destination: u32,
        snapshot: &MultiBufferSnapshot,
        editor: &mut Editor,
        cx: &mut Context<Editor>,
    ) -> Result<u32> {
        let (first, last) = source.into_inner();
        let count = last - first + 1;

        if self.remove_original {
            if (first..last).contains(&destination) {
                bail!("Cannot move a range of lines into itself");
            }
            if destination == last || destination + 1 == first {
                return Ok(last - 1);
            }
        }

        let line_end =
            |line: u32| Point::new(line - 1, snapshot.line_len(MultiBufferRow(line - 1)));
        let text = snapshot
            .text_for_range(Point::new(first - 1, 0)..line_end(last))
            .collect::<String>();
        // The very last row has no newline after it, so text added below it has to bring
        // a newline along in front.
        let row_count = snapshot.max_row().0 + 1;
        let insertion = if destination == row_count {
            let end = snapshot.max_point();
            (end..end, format!("\n{text}"))
        } else {
            let start = Point::new(destination, 0);
            (start..start, format!("{text}\n"))
        };

        if !self.remove_original {
            editor.edit([insertion], cx);
            return Ok(destination + count - 1);
        }

        let removed = if last < row_count {
            Point::new(first - 1, 0)..Point::new(last, 0)
        } else {
            // Likewise, removing the last row means removing the newline above it. There
            // is a line above, because the destination is outside the moved lines.
            line_end(first - 1)..snapshot.max_point()
        };
        editor.edit([insertion, (removed, String::new())], cx);
        if destination < first {
            Ok(destination + count - 1)
        } else {
            Ok(destination - 1)
        }
    }
}

fn parse_destination(destination: &str) -> Result<Position> {
    let mut chars = destination.trim().chars().peekable();
    let position = VimCommand::parse_position(&mut chars)
        .context("Type the line to put the text below, as in `:copy 35` or `:move 35`")?;
    if chars.next().is_some() {
        bail!("`{}` is not a line", destination.trim());
    }
    Ok(position)
}

/// The number of lines as Vim counts them. Zed shows one more, empty, row when the file
/// ends with a newline, and `$` must not refer to that row.
fn line_count(snapshot: &MultiBufferSnapshot) -> u32 {
    let last_row = snapshot.max_row();
    if last_row.0 > 0 && snapshot.line_len(last_row) == 0 {
        last_row.0
    } else {
        last_row.0 + 1
    }
}
