//! The questions that `:s///c` asks before it replaces each match.

use std::{collections::VecDeque, ops::Range};

use editor::{Anchor, Editor};
use gpui::{Context, Task, Window};
use language::{Point, TransactionId};
use multi_buffer::ToPoint as _;
use project::search::SearchQuery;
use workspace::searchable::{SearchToken, SearchableItem as _};

use crate::{
    Vim,
    state::{Mode, Operator},
};

/// The matches that have not been answered yet. The first one is the current question.
pub(crate) struct ConfirmSubstitute {
    matches: VecDeque<Range<Anchor>>,
    query: SearchQuery,
    /// The cursor before the questions began, where an undo returns to.
    original_cursor: Anchor,
    /// The first replacement, so that one undo can take back all of them.
    first_transaction: Option<TransactionId>,
}

impl Vim {
    pub(crate) fn start_confirm_substitute(
        &mut self,
        matches: Task<Vec<Range<Anchor>>>,
        query: SearchQuery,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        // Waiting keeps the keys of a macro, or of someone who types fast, in step with
        // the questions. An answer that came before its question would run as a command.
        let matches = cx.foreground_executor().block_on(matches);
        let Some(first_match) = matches.first().cloned() else {
            return;
        };

        // Leaving visual mode drops the pending operator, so it has to happen first.
        if self.mode.is_visual() {
            self.switch_mode(Mode::Normal, false, window, cx);
        }
        let Some(original_cursor) =
            self.update_editor(cx, |_, editor, _| editor.selections.newest_anchor().head())
        else {
            return;
        };
        self.push_operator(Operator::ConfirmSubstitute, window, cx);
        self.confirm_substitute = Some(ConfirmSubstitute {
            matches: matches.into(),
            query,
            original_cursor,
            first_transaction: None,
        });
        self.move_cursor_to(&first_match, false, window, cx);
    }

    pub(crate) fn answer_confirm_substitute(
        &mut self,
        answer: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(mut state) = self.confirm_substitute.take() else {
            self.clear_operator(window, cx);
            return;
        };

        let last_replaced = match answer {
            // Vim ignores enter here. Zed replaced the match before it knew the other
            // answers, so enter still does.
            "y" | "\n" => {
                let replaced = state.matches.drain(..1).collect::<Vec<_>>();
                self.replace_matches(replaced, &mut state, window, cx)
            }
            "n" => {
                state.matches.pop_front();
                None
            }
            "a" => {
                let replaced = state.matches.drain(..).collect::<Vec<_>>();
                self.replace_matches(replaced, &mut state, window, cx)
            }
            "l" => {
                let replaced = state.matches.drain(..1).collect::<Vec<_>>();
                state.matches.clear();
                self.replace_matches(replaced, &mut state, window, cx)
            }
            "q" => {
                state.matches.clear();
                None
            }
            _ => {
                self.confirm_substitute = Some(state);
                return;
            }
        };

        if let Some(next_match) = state.matches.front().cloned() {
            self.confirm_substitute = Some(state);
            self.move_cursor_to(&next_match, false, window, cx);
        } else {
            self.clear_operator(window, cx);
            // After a last answer that replaced nothing, the cursor stays on that match.
            if let Some(last_replaced) = last_replaced {
                self.move_cursor_to(&last_replaced, true, window, cx);
            }
        }
    }

    /// Replaces the matches and returns the last one.
    fn replace_matches(
        &mut self,
        matches: Vec<Range<Anchor>>,
        state: &mut ConfirmSubstitute,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<Range<Anchor>> {
        if state.first_transaction.is_none() {
            // Undo restores the cursor from before the first replacement.
            let original = state.original_cursor..state.original_cursor;
            self.move_cursor_to(&original, false, window, cx);
        }
        let transaction = self
            .update_editor(cx, |_, editor, cx| {
                let transaction = editor.transact(window, cx, |editor, window, cx| {
                    editor.replace_all(
                        &mut matches.iter(),
                        &state.query,
                        SearchToken::default(),
                        window,
                        cx,
                    );
                });
                if let Some(first_transaction) = state.first_transaction {
                    editor.group_until_transaction(first_transaction, cx);
                }
                transaction
            })
            .flatten();
        state.first_transaction = state.first_transaction.or(transaction);
        matches.into_iter().next_back()
    }

    fn move_cursor_to(
        &mut self,
        target: &Range<Anchor>,
        to_line_start: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.update_editor(cx, |_, editor: &mut Editor, cx| {
            let snapshot = editor.buffer().read(cx).snapshot(cx);
            let mut cursor = target.start.to_point(&snapshot);
            if to_line_start {
                cursor = Point::new(cursor.row, 0);
            }
            editor.change_selections(Default::default(), window, cx, |selections| {
                selections.select_ranges([cursor..cursor]);
            });
        });
    }
}
