//! What the site's HTTP handlers (`crate::api`) use of her beyond the
//! persona functions at `merope`'s root: onboarding, touch, the owner's look
//! into her, her life as the community sees it, and the few store details a
//! handler locks or reads itself.

pub mod doing {
    pub(crate) use crate::services::agent::merope::doing::{current, lazing};
}

pub mod observe {
    pub(crate) use crate::services::agent::merope::observe::snapshot;
}

pub mod onboarding_ai {
    pub(crate) use crate::services::agent::merope::onboarding_ai::{
        ArmVariantCheck, OnboardingAiError, check_arm_variant, check_upright_redraw,
        import_persona, observe_visual_from_portrait, read_portrait_framing, run_vision_call,
        side_by_side, suggest_display_name, suggest_persona, suggest_visual_design, vision_target,
    };
}

pub mod report_dna {
    pub(crate) use crate::services::agent::merope::report_dna::{
        DistillReportDnaError, MIN_PERSONA_REPORTS, count_report_platforms, distill_report_dna,
        sanitize_onboarding_tags, sanitize_onboarding_tags_for_language,
    };
}

pub mod stage {
    pub(crate) use crate::services::agent::merope::stage::view;
}

pub mod stickers {
    pub(crate) use crate::services::agent::merope::stickers::style_reference;
}

pub mod store {
    #[cfg(test)]
    pub(crate) use crate::services::agent::merope::store::latest_open_session;
    pub(crate) use crate::services::agent::merope::store::{
        PERSONA_MEMORY_SOURCES, PERSONA_ROW_ID, affect_from_state, lock_persona_on,
    };
}

pub mod strangers {
    pub(crate) use crate::services::agent::merope::strangers::SOURCE;
}

/// What syncing her reads (`services::persona_sync`): where her records are
/// kept, and what her mood settles toward.
pub mod sync {
    pub(crate) use crate::services::agent::merope::doing::PRESENT_NAMESPACE;
    pub(crate) use crate::services::agent::merope::on_mind::{
        KEEP_DAYS as ON_MIND_KEEP_DAYS, NAMESPACE as ON_MIND_NAMESPACE, RECORD as ON_MIND_RECORD,
    };
    pub(crate) use crate::services::agent::merope::pace::NAMESPACE as PACE_NAMESPACE;
    pub(crate) use crate::services::agent::merope::serial::NAMESPACE as SERIAL_NAMESPACE;
    pub(crate) use crate::services::agent::merope::soup::GAMES_NAMESPACE as SOUP_NAMESPACE;
    pub(crate) use crate::services::agent::merope::store::baseline_toward;
    pub(crate) use crate::services::agent::merope::undertone::{
        NAMESPACE as UNDERTONE_NAMESPACE, RECORD as UNDERTONE_RECORD,
    };
    pub(crate) use crate::services::agent::merope::vitals::NAMESPACE as VITALS_NAMESPACE;
}

pub mod touch {
    pub(crate) use crate::services::agent::merope::touch::{
        Invalid, TouchSummary, appraise_ongoing, ended,
    };
}
