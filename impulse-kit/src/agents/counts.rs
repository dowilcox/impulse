//! How many agents are at what, and how many things need the user: the one
//! definition the titlebar's Agents button, its menu, Agent Activity, the
//! sidebar's rows and the app icon's badge all count by.
//!
//! "Needs you" is what stops until the user acts: an agent blocked on a
//! question, an approval request, a task that's ready to finish, and an
//! agent with messages held back behind the user's draft. An agent that
//! finished and hasn't been looked at stops nothing, so it's counted apart.

use super::state_machine::AgentState;

/// Why an agent needs the user.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum AgentNeed {
    /// It asked something in its terminal and waits for the answer.
    Blocked,
    /// Other agents' messages wait for the user to send (or drop) the draft
    /// in its prompt.
    HeldMessages,
}

/// Why an agent in `state` needs the user, if it does. One that's blocked
/// and holds messages too is blocked: the answer comes first.
pub fn agent_need(state: AgentState, holds_messages: bool) -> Option<AgentNeed> {
    match state {
        AgentState::Exited => None,
        AgentState::NeedsInput => Some(AgentNeed::Blocked),
        _ => holds_messages.then_some(AgentNeed::HeldMessages),
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub struct AgentCounts {
    /// Agents running, whatever they're at.
    pub agents: usize,
    pub working: usize,
    /// Finished a turn the user hasn't looked at.
    pub finished: usize,
    /// Blocked on a question in their terminal.
    pub blocked: usize,
    /// Not blocked, but holding messages behind the user's draft.
    pub held: usize,
    /// Approval requests.
    pub requests: usize,
    /// Tasks waiting in Finish Task for the user.
    pub finish_ready: usize,
}

impl AgentCounts {
    /// Count an agent.
    pub fn add_agent(&mut self, state: AgentState, holds_messages: bool) {
        if state == AgentState::Exited {
            return;
        }
        self.agents += 1;
        match agent_need(state, holds_messages) {
            Some(AgentNeed::Blocked) => self.blocked += 1,
            Some(AgentNeed::HeldMessages) => self.held += 1,
            None if state == AgentState::Done => self.finished += 1,
            None if state == AgentState::Working => self.working += 1,
            None => {}
        }
    }

    /// The things waiting for the user: as many as Agent Activity lists
    /// under Needs You.
    pub fn needs_you(&self) -> usize {
        self.blocked + self.held + self.requests + self.finish_ready
    }

    /// `2 need you · 1 finished · 3 working`, leaving out what there's none
    /// of; `None` when there's nothing to say.
    pub fn summary(&self) -> Option<String> {
        let parts: Vec<String> = [
            needs_you_label(self.needs_you()),
            (self.finished > 0).then(|| format!("{} finished", self.finished)),
            (self.working > 0).then(|| format!("{} working", self.working)),
        ]
        .into_iter()
        .flatten()
        .collect();
        (!parts.is_empty()).then(|| parts.join(" · "))
    }
}

/// `1 needs you`, `2 need you`; `None` for none.
pub fn needs_you_label(count: usize) -> Option<String> {
    match count {
        0 => None,
        1 => Some("1 needs you".into()),
        n => Some(format!("{n} need you")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn finished_agents_are_counted_apart_from_what_needs_you() {
        let mut counts = AgentCounts::default();
        for state in [
            AgentState::NeedsInput,
            AgentState::Done,
            AgentState::Working,
            AgentState::Idle,
            AgentState::Exited,
        ] {
            counts.add_agent(state, false);
        }
        assert_eq!(counts.agents, 4);
        assert_eq!(counts.needs_you(), 1);
        assert_eq!(counts.finished, 1);
        assert_eq!(counts.working, 1);
        assert_eq!(
            counts.summary().as_deref(),
            Some("1 needs you · 1 finished · 1 working")
        );
    }

    #[test]
    fn requests_finish_ready_tasks_and_held_messages_need_you() {
        let mut counts = AgentCounts {
            requests: 1,
            finish_ready: 1,
            ..Default::default()
        };
        // Finished, but a message waits behind the draft: it needs you, and
        // isn't counted as finished too.
        counts.add_agent(AgentState::Done, true);
        assert_eq!(counts.needs_you(), 3);
        assert_eq!(counts.finished, 0);
        assert_eq!(counts.summary().as_deref(), Some("3 need you"));
    }

    #[test]
    fn an_agent_is_one_thing_however_many_reasons_it_has() {
        let mut counts = AgentCounts::default();
        counts.add_agent(AgentState::NeedsInput, true);
        assert_eq!(counts.needs_you(), 1);
        assert_eq!((counts.blocked, counts.held), (1, 0));
        assert_eq!(agent_need(AgentState::Exited, true), None);

        // Working while holding messages counts once under needs_you, not
        // also under working.
        let mut working_held = AgentCounts::default();
        working_held.add_agent(AgentState::Working, true);
        assert_eq!(working_held.agents, 1);
        assert_eq!(working_held.needs_you(), 1);
        assert_eq!((working_held.held, working_held.working), (1, 0));
        assert_eq!(working_held.summary().as_deref(), Some("1 needs you"));
    }

    #[test]
    fn nothing_running_says_nothing() {
        assert_eq!(AgentCounts::default().summary(), None);
        let mut idle = AgentCounts::default();
        idle.add_agent(AgentState::Idle, false);
        assert_eq!(idle.summary(), None);
    }
}
