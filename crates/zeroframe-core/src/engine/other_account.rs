//! Elevated-as-another-account rules (`OtherAccount` re-exported from `platform` plus report helper).
//! Faithful Rust port of `Zeroframe.Core/Engine/OtherAccount.cs`.

pub use crate::platform::OtherAccount;

use crate::engine::tweak_engine::TweakReport;
use crate::model::{Tweak, TweakState};

/// True when the tweak changes the signed-in user's own settings and a run as another account leaves it out.
pub fn leaves_out_tweak(tweak: &Tweak) -> bool {
    OtherAccount::leaves_out_tweak(tweak)
}

/// True when the tweak changes the signed-in user's own settings and applies to this PC.
pub fn leaves_out_report(report: &TweakReport) -> bool {
    leaves_out_tweak(&report.tweak) && report.state != TweakState::NotApplicable
}
