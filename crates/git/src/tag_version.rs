//! Sugerencia del siguiente tag a partir de los que ya hay, con versionado
//! semántico (TAG-05).

use semver::{BuildMetadata, Prerelease, Version};

/// El último tag con versión y los tres siguientes posibles, con el mismo
/// prefijo (`v1.2.3` → `v1.2.4`, `v1.3.0`, `v2.0.0`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NextTags {
    pub latest: String,
    pub patch: String,
    pub minor: String,
    pub major: String,
}

/// Prefijo y versión de un tag: `v1.2.3`, `1.2`, `release-2.0.0-rc.1`. Se
/// admiten versiones de una o dos cifras (se completan con ceros).
fn parse(tag: &str) -> Option<(&str, Version)> {
    let start = tag.find(|c: char| c.is_ascii_digit())?;
    let (prefix, rest) = tag.split_at(start);
    if prefix.len() > 16 || prefix.contains(['/', ' ']) {
        return None;
    }
    if let Ok(version) = Version::parse(rest) {
        return Some((prefix, version));
    }
    let numbers: Vec<u64> = rest
        .split('.')
        .map(str::parse)
        .collect::<Result<_, _>>()
        .ok()?;
    match numbers[..] {
        [major] => Some((prefix, Version::new(major, 0, 0))),
        [major, minor] => Some((prefix, Version::new(major, minor, 0))),
        _ => None,
    }
}

/// Siguientes tags tras el de mayor versión. `None` si ninguno la tiene.
pub fn next_tags<'a>(tags: impl IntoIterator<Item = &'a str>) -> Option<NextTags> {
    let (latest, prefix, version) = tags
        .into_iter()
        .filter_map(|tag| parse(tag).map(|(prefix, version)| (tag, prefix, version)))
        .max_by(|a, b| a.2.cmp(&b.2))?;
    let release = |major, minor, patch| {
        let mut version = Version::new(major, minor, patch);
        version.pre = Prerelease::EMPTY;
        version.build = BuildMetadata::EMPTY;
        format!("{prefix}{version}")
    };
    // De una prerrelease, el siguiente parche es la versión final.
    let patch = if version.pre.is_empty() {
        release(version.major, version.minor, version.patch + 1)
    } else {
        release(version.major, version.minor, version.patch)
    };
    Some(NextTags {
        latest: latest.to_owned(),
        patch,
        minor: release(version.major, version.minor + 1, 0),
        major: release(version.major + 1, 0, 0),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use pretty_assertions::assert_eq;

    #[test]
    fn the_next_tags_follow_the_highest_version_and_keep_its_prefix() {
        let next = next_tags(["v1.2.3", "v1.10.0", "v1.9.9", "nota", "v2.0.0-rc.1+abc"]);
        assert_eq!(
            next,
            Some(NextTags {
                latest: "v2.0.0-rc.1+abc".into(),
                patch: "v2.0.0".into(),
                minor: "v2.1.0".into(),
                major: "v3.0.0".into(),
            })
        );
        let next = next_tags(["release-1.4", "release-1.3.7"]).unwrap();
        assert_eq!(
            (
                next.latest.as_str(),
                next.patch.as_str(),
                next.minor.as_str()
            ),
            ("release-1.4", "release-1.4.1", "release-1.5.0")
        );
        let next = next_tags(["3"]).unwrap();
        assert_eq!(next.major, "4.0.0");
        assert_eq!(next_tags(["nota", "feature/1.2.3", "1.2.3.4"]), None);
        assert_eq!(next_tags([]), None);
    }
}
