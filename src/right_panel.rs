//! The right panel: working changes and the commit box while the working tree is selected, the
//! selected commit's details otherwise. OWNER: work agent.
use crate::changes::WorkingChanges;
use crate::commit_details::CommitDetails;
use crate::project::Project;
use gpui::*;

use crate::actions::FocusCommitMessage;

pub struct RightPanel {
    project: Entity<Project>,
    changes: Entity<WorkingChanges>,
    details: Entity<CommitDetails>,
    focus: FocusHandle,
}

impl RightPanel {
    pub fn new(project: Entity<Project>, window: &mut Window, cx: &mut Context<Self>) -> Self {
        cx.observe(&project, |_, _, cx| cx.notify()).detach();
        let changes = cx.new(|cx| WorkingChanges::new(project.clone(), window, cx));
        let details = cx.new(|cx| CommitDetails::new(project.clone(), window, cx));
        Self { project, changes, details, focus: cx.focus_handle() }
    }

    /// ⇧⌘M: the working tree, with the caret in the commit message.
    pub fn focus_commit(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.project.update(cx, |p, cx| p.select_commit(None, cx));
        let message = self.changes.read(cx).message();
        message.update(cx, |s, cx| s.focus(window, cx));
    }
}

impl RightPanel {
    /// The working-changes list and commit box (the window routes the commit shortcuts here).
    pub fn changes(&self) -> Entity<WorkingChanges> {
        self.changes.clone()
    }
}

impl Focusable for RightPanel {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus.clone()
    }
}

impl Render for RightPanel {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let c = crate::theme::ui(cx);
        let wip = self.project.read(cx).selected_commit.is_none();
        div()
            .id("right-panel")
            .size_full()
            .bg(c.sidebar)
            .on_action(cx.listener(|this, _: &FocusCommitMessage, window, cx| this.focus_commit(window, cx)))
            .child(if wip { self.changes.clone().into_any_element() } else { self.details.clone().into_any_element() })
    }
}
