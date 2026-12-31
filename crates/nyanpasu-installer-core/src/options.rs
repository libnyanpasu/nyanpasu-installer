//! A missing decision on upgrade preserves live state, even when an old preference disagrees.
use crate::{
    cli::{Args, UiMode},
    model::PluginOptions,
};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
pub const PATH: &str = "cli-path";
pub const DESKTOP: &str = "desktop-shortcut";
pub const START: &str = "start-menu-shortcut";
pub const AUTO: &str = "autostart";

#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct OptionState {
    pub checked: bool,
    pub preserve: bool,
    #[serde(default)]
    pub disabled: bool,
    #[serde(default)]
    pub order: usize,
}
pub type Options = BTreeMap<String, OptionState>;
#[derive(Clone, Copy)]
pub struct HookOptionSpec {
    pub id: &'static str,
    pub enable: &'static str,
    pub disable: &'static str,
    pub interactive: bool,
    pub unattended: bool,
    pub shortcut: bool,
}
impl HookOptionSpec {
    pub fn enabled(self, p: &PluginOptions) -> bool {
        match self.id {
            PATH => p.cli_path,
            AUTO => p.run_value.is_some(),
            _ => true,
        }
    }
}
pub fn specs() -> impl Iterator<Item = &'static HookOptionSpec> {
    crate::integration::hooks()
        .into_iter()
        .flat_map(|h| h.options())
}
pub fn defaults(args: &Args, existing: bool, p: Option<&PluginOptions>) -> Options {
    defaults_with(args, existing, p, specs())
}
pub fn defaults_with(
    args: &Args,
    existing: bool,
    p: Option<&PluginOptions>,
    specs: impl Iterator<Item = &'static HookOptionSpec>,
) -> Options {
    specs
        .filter(|spec| p.is_none_or(|p| spec.enabled(p)))
        .enumerate()
        .map(|(order, spec)| {
            let explicit = args.options.get(spec.id).copied();
            let suppressed = spec.shortcut && (args.no_shortcuts || args.update);
            let checked = !suppressed
                && explicit.unwrap_or(if args.ui == UiMode::Interactive {
                    spec.interactive
                } else {
                    spec.unattended
                });
            (
                spec.id.to_owned(),
                OptionState {
                    checked,
                    preserve: suppressed || (existing && explicit.is_none()),
                    disabled: suppressed,
                    order,
                },
            )
        })
        .collect()
}
