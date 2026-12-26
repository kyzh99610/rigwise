//! Firmware updates of TEAMGROUP's SSDs (disk page): which of the maker's update tools a drive needs
//! next, and what comes after it.
//!
//! TEAMGROUP has one tool per product and starting version, all on one long page: a GE PRO on 050g020U
//! needs three of them in order, and rows of other products (GC PRO, GA PRO) name the same versions. The
//! owner of one took the wrong row three times in ten minutes (COLORFUL X870E, 2026-12-26). RigWise
//! names the one that fits and links it; it never downloads or runs one: an update may erase the drive,
//! and not all of them are signed. Looked at so far are two of the ten packages, both GE PRO's (to
//! 050g05AS and to 050g05E7): no signature on their programs, and manuals that warn of lost data and
//! show a RUN button and a shutdown at the end. The card's words leave room for the others.
//!
//! The list is built in, read from the maker's download page on `CHECKED` (its schema.org list of names
//! and files) and from the folder names inside the packages, which carry the models. Not in it, because
//! nothing says which drives they are for: the tools for MP34 and Z340, whose drives share model names.

use serde::Serialize;

pub const PAGE: &str = "https://service.teamgroupinc.com/en/support/download/";
/// the day the list below was read
const CHECKED: &str = "2026-12-26";

struct Tool {
    /// the product as its row on the page has it
    product: &'static str,
    /// model names as Windows shows them, without "T-FORCE"
    models: &'static [&'static str],
    /// the versions it starts from
    from: &'static [&'static str],
    to: &'static str,
    date: &'static str,
    file: &'static str,
}

const GE: &[&str] = &["TM8FFS002T", "TM8FFS004T"];
const GC: &[&str] = &["TM8FFL002T", "TM8FFL004T"];

const TOOLS: &[Tool] = &[
    Tool { product: "GE PRO 2TB & 4TB", models: GE, from: &["050g011C"], to: "050g020U", date: "2024-07-09", file: "050g020u-version-firmware-update-tool-0e5d61.zip" },
    Tool { product: "GE PRO 2TB & 4TB", models: GE, from: &["050g0125"], to: "050g020U", date: "2024-07-09", file: "050g020u-version-firmware-update-tool-0e5d61.zip" },
    Tool { product: "GE PRO 2TB & 4TB", models: GE, from: &["050g020U"], to: "050g050G", date: "2025-02-13", file: "050g050g-version-firmware-update-tool-04fe2f.zip" },
    // one package with a folder for each pair of models; the one after it has no folder for the BR drives
    Tool { product: "GE PRO 2TB & 4TB", models: &["TM8FFS002T", "TM8FFS004T", "TM8FFSBR2T", "TM8FFSBR4T"], from: &["050g050G"], to: "050g05AS", date: "2025-07-01", file: "050g05as-version-firmware-update-tool-748ff3.zip" },
    Tool { product: "GE PRO 2TB & 4TB", models: GE, from: &["050g05AS"], to: "050g05E7", date: "2026-08-17", file: "050g05e7-version-firmware-update-tool-f5a06f.zip" },
    Tool { product: "GC PRO 2TB & 4TB", models: GC, from: &["050g050G"], to: "050g0554", date: "2025-02-10", file: "050g0554-version-firmware-update-tool-ad233a.zip" },
    Tool { product: "GC PRO 2TB & 4TB", models: GC, from: &["050g0554"], to: "050g05AS", date: "2025-07-01", file: "050g05as-version-firmware-update-tool-b793b8.zip" },
    Tool { product: "GC PRO 2TB & 4TB", models: GC, from: &["050g05AS"], to: "050g05E7", date: "2026-08-17", file: "050g05e7-version-firmware-update-tool-c9fad8.zip" },
    Tool { product: "GA PRO 1TB & 2TB & 4TB", models: &["TM8FFJ001T", "TM8FFJ002T", "TM8FFJX32T", "TM8FFJX34T"], from: &["050g0554"], to: "050g05AS", date: "2025-07-01", file: "050g05as-version-firmware-update-tool-950554.zip" },
    Tool { product: "GA PRO 1TB & 2TB & 4TB& 8TB", models: &["TM8FFJ001T", "TM8FFJ002T", "TM8FFJX32T", "TM8FFJX34T", "TM8FFJX38T"], from: &["050g05AS", "050g05BG"], to: "050g05E7", date: "2026-10-21", file: "050g05e7-version-firmware-update-tool-688c58.zip" },
    Tool { product: "G70 PRO 4TB & 8TB", models: &["TM8FFHX34T", "TM8FFHX38T"], from: &["050g05AS", "050g05BG"], to: "050g05E7", date: "2026-08-17", file: "050g05e7-version-firmware-update-tool-4c87f1.zip" },
];

/// One update: the tool that takes the drive from one version to the next.
#[derive(Serialize, Clone, Debug, Default, PartialEq)]
pub struct Step {
    pub from: String,
    pub to: String,
    /// its row on the maker's page, for when the link no longer works
    pub row: String,
    /// the day the maker published it
    pub date: String,
    pub url: String,
}

#[derive(Serialize, Clone, Debug, Default, PartialEq)]
pub struct Guide {
    /// the model name the tool shows and its folder carries ("TM8FFS002T")
    pub model: String,
    /// the newest version the list has for this model
    pub newest: String,
    /// the updates still to do, in order; none when the drive has `newest`
    pub steps: Vec<Step>,
    pub checked: String,
}

/// A drive sold by TEAMGROUP: "T-FORCE TM8FFS002T", "TEAM TM8FP4002T".
pub fn is_teamgroup(model: &str) -> bool {
    model.split_whitespace().next().is_some_and(|w| ["T-FORCE", "TEAM", "TEAMGROUP"].iter().any(|b| w.eq_ignore_ascii_case(b)))
}

/// The updates from `firmware` on. None when the list says nothing about this drive: another model, or a
/// version no tool starts from or leads to.
pub fn guide(model: &str, firmware: &str) -> Option<Guide> {
    if !is_teamgroup(model) {
        return None;
    }
    let model = model.split_whitespace().find(|w| TOOLS.iter().any(|t| t.models.contains(w)))?;
    let mine = || TOOLS.iter().filter(|t| t.models.contains(&model));
    let mut at = firmware.trim();
    if !mine().any(|t| t.to == at || t.from.contains(&at)) {
        return None;
    }
    let mut steps: Vec<Step> = vec![];
    while let Some(t) = mine().find(|t| t.from.contains(&at)).filter(|_| steps.len() < TOOLS.len()) {
        steps.push(Step {
            from: at.into(),
            to: t.to.into(),
            row: format!("{} (FW: {})", t.product, t.from.join("/")),
            date: t.date.into(),
            url: format!("https://service.teamgroupinc.com/files/{}", t.file),
        });
        at = t.to;
    }
    Some(Guide { model: model.into(), newest: at.into(), steps, checked: CHECKED.into() })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn path(model: &str, firmware: &str) -> Option<Vec<String>> {
        guide(model, firmware).map(|g| g.steps.into_iter().map(|s| s.to).collect())
    }

    /// The drive of the COLORFUL X870E, 2026-12-26: three tools in order, then none.
    #[test]
    fn one_tool_after_another() {
        let g = guide("T-FORCE TM8FFS002T", "050g020U").unwrap();
        assert_eq!(g.steps.iter().map(|s| (s.from.as_str(), s.to.as_str())).collect::<Vec<_>>(), [("050g020U", "050g050G"), ("050g050G", "050g05AS"), ("050g05AS", "050g05E7")]);
        assert_eq!((g.model.as_str(), g.newest.as_str(), g.steps[0].row.as_str()), ("TM8FFS002T", "050g05E7", "GE PRO 2TB & 4TB (FW: 050g020U)"));
        assert_eq!(g.steps[0].url, "https://service.teamgroupinc.com/files/050g050g-version-firmware-update-tool-04fe2f.zip");
        let done = guide("T-FORCE TM8FFS002T", "050g05E7").unwrap();
        assert!(done.steps.is_empty() && done.newest == "050g05E7");
    }

    /// The same version means another tool on another product, and nothing is said about what the list
    /// doesn't have.
    #[test]
    fn never_another_drives_tool() {
        assert_eq!(path("T-FORCE TM8FFS004T", "050g050G").unwrap(), ["050g05AS", "050g05E7"]);
        assert_eq!(path("T-FORCE TM8FFL002T", "050g050G").unwrap(), ["050g0554", "050g05AS", "050g05E7"]);
        assert_eq!(path("T-FORCE TM8FFHX38T", "050g05BG").unwrap(), ["050g05E7"]);
        assert_eq!(path("T-FORCE TM8FFSBR2T", "050g050G").unwrap(), ["050g05AS"]);
        assert_eq!(path("T-FORCE TM8FFSBR2T", "050g020U"), None);
        for (model, firmware) in [("T-FORCE TM8FFS002T", "050g9999"), ("T-FORCE TM8FFS002T", ""), ("T-FORCE TM8FFS002T0", "050g020U"), ("TEAM TM8FP4002T", "VB441D63"), ("KINGSTON TM8FFS002T", "050g020U")] {
            assert_eq!(guide(model, firmware), None, "{model} {firmware}");
        }
        assert!(is_teamgroup("TEAM TM8FP4002T") && !is_teamgroup("Teamwork SSD") && !is_teamgroup(""));
    }

    /// At most one tool for a model and version, every path ends, every package is named after the
    /// version it brings.
    #[test]
    fn the_list_is_sound() {
        for t in TOOLS {
            assert!(t.file.starts_with(&t.to.to_lowercase()) && t.file.ends_with(".zip") && !t.from.contains(&t.to), "{}", t.file);
            for m in t.models {
                for f in t.from {
                    assert_eq!(TOOLS.iter().filter(|x| x.models.contains(m) && x.from.contains(f)).count(), 1, "{m} {f}");
                    let g = guide(&format!("T-FORCE {m}"), f).unwrap();
                    assert!(!g.steps.is_empty() && guide(&format!("T-FORCE {m}"), &g.newest).unwrap().steps.is_empty(), "{m} {f}");
                }
            }
        }
    }
}
