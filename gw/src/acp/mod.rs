//! Caller-owned execution bookkeeping. No production CLI providers are enabled here.
//! Callers must serialize access and reap the owned process before `reaped`.
pub mod transport;

use anyhow::{ensure, Context, Result};
use serde_json::Value;
use std::{
    collections::HashMap,
    time::{Duration, Instant},
};

pub struct Limits {
    pub conversations: usize,
    pub result_bytes: usize,
    pub idle: Duration,
    pub absolute: Duration,
    pub generation: Duration,
    pub tool_wait: Duration,
}
impl Default for Limits {
    fn default() -> Self {
        Self {
            conversations: 32,
            result_bytes: 1024 * 1024,
            idle: Duration::from_secs(300),
            absolute: Duration::from_secs(1800),
            generation: Duration::from_secs(120),
            tool_wait: Duration::from_secs(60),
        }
    }
}
#[derive(PartialEq)]
enum State {
    Idle,
    Running,
    Waiting,
    Closed,
}
struct Conversation {
    principal: String,
    provider: String,
    profile: String,
    state: State,
    created: Instant,
    touched: Instant,
    started: Instant,
    pending: Option<Pending>,
}
struct Pending {
    id: String,
    name: String,
    arguments: Value,
    since: Instant,
}
/// An accepted result is consumed once. Delivery failure must call `unknown`;
/// neither the result nor the originating tool may be automatically replayed.
pub struct Resume {
    pub conversation: String,
    pub tool: String,
    pub arguments: Value,
    pub result: Value,
}
pub struct Registry {
    limits: Limits,
    conversations: HashMap<String, Conversation>,
}
fn opaque() -> Result<String> {
    Ok(crate::login::pkce::b64url(
        &crate::login::pkce::random_bytes(32)?,
    ))
}
impl Registry {
    pub fn new(limits: Limits) -> Result<Self> {
        ensure!(
            limits.conversations > 0
                && limits.result_bytes > 0
                && !limits.idle.is_zero()
                && !limits.absolute.is_zero()
                && !limits.generation.is_zero()
                && !limits.tool_wait.is_zero(),
            "invalid execution limits"
        );
        Ok(Self {
            limits,
            conversations: HashMap::new(),
        })
    }
    pub fn open(
        &mut self,
        principal: &str,
        provider: &str,
        profile: &str,
        now: Instant,
    ) -> Result<String> {
        ensure!(
            !principal.is_empty() && !provider.is_empty() && !profile.is_empty(),
            "execution identity required"
        );
        ensure!(
            self.conversations.len() < self.limits.conversations,
            "execution capacity reached"
        );
        ensure!(
            !self
                .conversations
                .values()
                .any(|c| c.provider == provider && c.profile == profile),
            "profile busy"
        );
        let id = opaque()?;
        self.conversations.insert(
            id.clone(),
            Conversation {
                principal: principal.into(),
                provider: provider.into(),
                profile: profile.into(),
                state: State::Idle,
                created: now,
                touched: now,
                started: now,
                pending: None,
            },
        );
        Ok(id)
    }
    fn owned(&mut self, principal: &str, id: &str) -> Result<&mut Conversation> {
        let c = self
            .conversations
            .get_mut(id)
            .context("unknown execution")?;
        ensure!(c.principal == principal, "unknown execution");
        Ok(c)
    }
    fn check(&mut self, principal: &str, id: &str, now: Instant) -> Result<&mut Conversation> {
        let (idle, absolute, generation, wait) = (
            self.limits.idle,
            self.limits.absolute,
            self.limits.generation,
            self.limits.tool_wait,
        );
        let c = self.owned(principal, id)?;
        let expired = now.saturating_duration_since(c.created) >= absolute
            || now.saturating_duration_since(c.touched) >= idle
            || (c.state != State::Idle && now.saturating_duration_since(c.started) >= generation)
            || c.pending
                .as_ref()
                .is_some_and(|p| now.saturating_duration_since(p.since) >= wait);
        if expired {
            c.state = State::Closed;
            c.pending = None;
        }
        ensure!(
            c.state != State::Closed,
            "execution closed or expired; cancel and reap before releasing profile"
        );
        Ok(c)
    }
    pub fn start(&mut self, principal: &str, id: &str, now: Instant) -> Result<()> {
        let c = self.check(principal, id, now)?;
        ensure!(c.state == State::Idle, "generation already active");
        c.state = State::Running;
        c.started = now;
        c.touched = now;
        Ok(())
    }
    /// Only validated, declared schemas may reach this API. One serial tool at a time.
    pub fn wait_tool(
        &mut self,
        principal: &str,
        id: &str,
        name: &str,
        arguments: Value,
        now: Instant,
    ) -> Result<String> {
        ensure!(!name.is_empty(), "tool name missing");
        ensure!(
            serde_json::to_vec(&arguments)?.len() <= self.limits.result_bytes,
            "tool arguments exceed limit"
        );
        let c = self.check(principal, id, now)?;
        ensure!(c.state == State::Running, "generation not running");
        let tool = opaque()?;
        c.pending = Some(Pending {
            id: tool.clone(),
            name: name.into(),
            arguments,
            since: now,
        });
        c.state = State::Waiting;
        c.touched = now;
        Ok(tool)
    }
    pub fn accept(
        &mut self,
        principal: &str,
        tool: &str,
        result: Value,
        now: Instant,
    ) -> Result<Resume> {
        ensure!(
            serde_json::to_vec(&result)?.len() <= self.limits.result_bytes,
            "tool result exceeds limit"
        );
        let id = self
            .conversations
            .iter()
            .find(|(_, c)| {
                c.principal == principal && c.pending.as_ref().is_some_and(|p| p.id == tool)
            })
            .map(|(id, _)| id.clone())
            .context("unknown or consumed tool invocation")?;
        let c = self.check(principal, &id, now)?;
        ensure!(c.state == State::Waiting, "tool not pending");
        let p = c.pending.take().context("tool not pending")?;
        c.state = State::Running;
        c.touched = now;
        Ok(Resume {
            conversation: id,
            tool: p.name,
            arguments: p.arguments,
            result,
        })
    }
    pub fn complete(&mut self, principal: &str, id: &str, now: Instant) -> Result<()> {
        let c = self.check(principal, id, now)?;
        ensure!(c.state == State::Running, "generation not running");
        c.state = State::Idle;
        c.touched = now;
        Ok(())
    }
    /// Delivery ambiguity, cancellation and vendor failure all prohibit replay.
    pub fn unknown(&mut self, principal: &str, id: &str) -> Result<()> {
        let c = self.owned(principal, id)?;
        c.state = State::Closed;
        c.pending = None;
        Ok(())
    }
    /// Collect teardown work; expiry never releases a profile before process cleanup.
    pub fn expire(&mut self, now: Instant) -> Vec<String> {
        let candidates: Vec<_> = self
            .conversations
            .iter()
            .map(|(id, c)| (id.clone(), c.principal.clone()))
            .collect();
        candidates
            .into_iter()
            .filter_map(|(id, p)| self.check(&p, &id, now).is_err().then_some(id))
            .collect()
    }
    /// Owner confirms the subprocess and pending transport have been torn down.
    pub fn reaped(&mut self, principal: &str, id: &str) -> Result<()> {
        ensure!(
            self.owned(principal, id)?.state == State::Closed,
            "close execution before reap acknowledgement"
        );
        self.conversations.remove(id);
        Ok(())
    }
}
