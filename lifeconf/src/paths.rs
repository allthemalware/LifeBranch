// SPDX-License-Identifier: GPL-3.0-or-later
// Where everything lives. All consumer configs are written to their standard
// XDG locations under $HOME/.config; on an installed rice those paths are
// symlinks back into the repo (install.sh), so writing here transparently
// updates the tracked source too. LIFECONF_HOME overrides the base for tests
// so a smoke run never touches the user's live dotfiles.
//
// Alongside mode (install.sh --alongside) is LifeBranch installed as a second
// login session next to another niri setup. That setup owns ~/.config/niri,
// kitty, fuzzel and waybar, so LifeBranch's files for those consumers live
// under ~/.config/lifebranch/ instead, and the menu theme goes to lifemenu's
// own config (which lifemenu reads before fuzzel.ini). The marker is a file,
// not an environment variable, so a lifeconf started from the other session
// still writes to the right places.

pub struct Paths {
    pub home: String,
    pub alongside: bool,
}

/// Consumers the other setup owns in alongside mode: their files move under
/// ~/.config/lifebranch/.
const RELOCATED: [&str; 3] = ["niri/", "kitty/", "waybar/"];

impl Paths {
    pub fn resolve() -> Paths {
        let home = std::env::var("LIFECONF_HOME")
            .or_else(|_| std::env::var("HOME"))
            .unwrap_or_else(|_| ".".into());
        let alongside = std::path::Path::new(&format!("{home}/.config/lifebranch/alongside")).exists();
        Paths { home, alongside }
    }

    pub fn config(&self, rel: &str) -> String {
        format!("{}/.config/{}", self.home, self.relocate(rel))
    }

    fn relocate(&self, rel: &str) -> String {
        if !self.alongside {
            return rel.into();
        }
        if rel == "fuzzel/fuzzel.ini" {
            return "lifemenu/config".into();
        }
        if RELOCATED.iter().any(|d| rel.starts_with(d)) {
            return format!("lifebranch/{rel}");
        }
        rel.into()
    }

    /// Whether pushing changes into running processes reaches LifeBranch's
    /// own. Always true for a normal install. In alongside mode only inside
    /// the LifeBranch session (its wrapper exports LIFEBRANCH_SESSION): from
    /// the other session, `pkill -x swayidle` and friends would hit that
    /// session's processes instead.
    pub fn live(&self) -> bool {
        !self.alongside || std::env::var_os("LIFEBRANCH_SESSION").is_some()
    }

    pub fn cache(&self, rel: &str) -> String {
        format!("{}/.cache/{}", self.home, rel)
    }

    /// theme.toml — lifeconf's own canonical state file.
    pub fn theme_toml(&self) -> String {
        self.config("lifeconf/theme.toml")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn paths(alongside: bool) -> Paths {
        Paths { home: "/h".into(), alongside }
    }

    #[test]
    fn normal_install_writes_standard_locations() {
        let p = paths(false);
        assert_eq!(p.config("niri/local.kdl"), "/h/.config/niri/local.kdl");
        assert_eq!(p.config("fuzzel/fuzzel.ini"), "/h/.config/fuzzel/fuzzel.ini");
        assert_eq!(p.config("kitty/olive.conf"), "/h/.config/kitty/olive.conf");
        assert!(p.live());
    }

    #[test]
    fn alongside_keeps_out_of_the_other_setups_configs() {
        let p = paths(true);
        assert_eq!(p.config("niri/local.kdl"), "/h/.config/lifebranch/niri/local.kdl");
        assert_eq!(p.config("kitty/olive.conf"), "/h/.config/lifebranch/kitty/olive.conf");
        assert_eq!(p.config("waybar/style.css"), "/h/.config/lifebranch/waybar/style.css");
        assert_eq!(p.config("fuzzel/fuzzel.ini"), "/h/.config/lifemenu/config");
        // LifeBranch's own consumers keep their usual homes.
        assert_eq!(p.config("lifebar/config"), "/h/.config/lifebar/config");
        assert_eq!(p.config("swaylock/config"), "/h/.config/swaylock/config");
        assert_eq!(p.theme_toml(), "/h/.config/lifeconf/theme.toml");
    }

    #[test]
    fn alongside_prefix_match_is_by_directory() {
        // "niri-extra/..." is not niri's directory.
        assert_eq!(paths(true).config("niri-extra/x"), "/h/.config/niri-extra/x");
    }
}
