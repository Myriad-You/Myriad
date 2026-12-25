//! Which way going over a talk goes: as the site always did, that with the
//! core's steps held to it beside it (`super::beside`), or by the core's
//! steps (`myriad_memory::keep::step`). The site's settings say
//! (`memory_settling_beside`, `memory_settling_by_core`), read once as a job
//! is taken up: it goes one way to its end, what follows its commit too.
//! Work that is no job's goes as it always did.
//!
//! A test says which way for a part of it ([`Part::on`]), or the environment
//! does (`MYRIAD_NOT_TO_KEEP_WAY`, `MYRIAD_PASS_WAY`, `MYRIAD_NODES_WAY`:
//! `taped`, `stepped`).

#[cfg(test)]
use std::cell::Cell;

use crate::config::DynamicConfig;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(in crate::services::agent::merope) enum Way {
    /// As the site always did.
    Here,
    /// So too, on a tape the core's steps are then held to.
    Taped,
    /// By the core's steps, and not here.
    Stepped,
}

/// A part of it that goes its own way in tests.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub(in crate::services::agent::merope) enum Part {
    /// What they asked not to keep (`asked::stepped`).
    NotToKeep,
    /// A pass of a private talk (`settle_raw::stepped`).
    Pass,
    /// What it kept put on her nodes, and how their life stands
    /// (`memory_nodes::stepped`).
    Nodes,
}

impl Way {
    #[cfg_attr(test, allow(dead_code))]
    fn set_in(config: &DynamicConfig) -> Self {
        match (
            config.memory_settling_by_core,
            config.memory_settling_beside,
        ) {
            (true, _) => Self::Stepped,
            (false, true) => Self::Taped,
            (false, false) => Self::Here,
        }
    }

    /// As the site's settings say now.
    #[cfg(not(test))]
    pub(super) async fn as_set() -> Self {
        Self::set_in(&*crate::GLOBAL_DYNAMIC_CONFIG.read().await)
    }

    /// As a test says itself ([`as_though_set`]), whatever another has set.
    #[cfg(test)]
    #[allow(clippy::unused_async)]
    pub(super) async fn as_set() -> Self {
        AS_SET.get().unwrap_or(Self::Here)
    }
}

impl Part {
    pub(super) fn name(self) -> &'static str {
        match self {
            Self::NotToKeep => "notToKeep",
            Self::Pass => "pass",
            Self::Nodes => "nodes",
        }
    }

    /// The way it goes now.
    pub(in crate::services::agent::merope) fn way(self) -> Way {
        #[cfg(test)]
        if let Some(way) = self.said() {
            return way;
        }
        super::beside::way()
    }
}

#[cfg(test)]
thread_local! {
    static WAYS: [Cell<Option<Way>>; 3] = const { [const { Cell::new(None) }; 3] };
    static AS_SET: Cell<Option<Way>> = const { Cell::new(None) };
}

#[cfg(test)]
impl Way {
    pub(in crate::services::agent::merope) const ALL: [Self; 3] =
        [Self::Here, Self::Taped, Self::Stepped];
}

/// The way before, once this is dropped.
#[cfg(test)]
#[must_use]
pub(in crate::services::agent::merope) struct On(Option<Part>, Option<Way>);

#[cfg(test)]
impl Drop for On {
    fn drop(&mut self) {
        match self.0 {
            Some(part) => WAYS.with(|ways| ways[part as usize].set(self.1)),
            None => AS_SET.set(self.1),
        }
    }
}

#[cfg(test)]
impl Part {
    /// It goes `way` on this thread, till what is given back is dropped.
    pub(in crate::services::agent::merope) fn on(self, way: Way) -> On {
        let before = WAYS.with(|ways| ways[self as usize].replace(Some(way)));
        On(Some(self), before)
    }

    /// The way a test says, or the environment; none as neither does.
    pub(super) fn said(self) -> Option<Way> {
        let said = WAYS.with(|ways| ways[self as usize].get());
        said.or_else(|| {
            let name = match self {
                Self::NotToKeep => "MYRIAD_NOT_TO_KEEP_WAY",
                Self::Pass => "MYRIAD_PASS_WAY",
                Self::Nodes => "MYRIAD_NODES_WAY",
            };
            match std::env::var(name).ok()?.as_str() {
                "taped" => Some(Way::Taped),
                "stepped" => Some(Way::Stepped),
                way => panic!("{name} names no way: {way}"),
            }
        })
    }
}

/// Jobs taken up on this thread go as though the settings said `way`, till
/// what is given back is dropped.
#[cfg(test)]
pub(in crate::services::agent::merope) fn as_though_set(way: Way) -> On {
    On(None, AS_SET.replace(Some(way)))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Neither set, it goes as it always did; and by the core's steps there
    /// is nothing to hold them to.
    #[test]
    fn as_the_settings_say() {
        let mut config = DynamicConfig::default();
        assert_eq!(Way::set_in(&config), Way::Here);
        config.memory_settling_beside = true;
        assert_eq!(Way::set_in(&config), Way::Taped);
        config.memory_settling_by_core = true;
        assert_eq!(Way::set_in(&config), Way::Stepped);
        config.memory_settling_beside = false;
        assert_eq!(Way::set_in(&config), Way::Stepped);
    }
}
