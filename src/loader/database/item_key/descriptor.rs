//! Structured identities with the existing string representation at storage boundaries.
//!
//! A site describes provenance, not permission to edit. Expansion offsets and
//! cfg-only paths cannot be promoted to written source ranges by this codec.

use tracing::instrument;

/// An interned identity, file scope, crate scope, or text with no resolvable site.
/// Serde deliberately retains the previous string wire format.
#[derive(Debug, Clone, PartialEq, Eq, Hash, serde::Serialize, serde::Deserialize)]
#[serde(from = "String", into = "String")]
pub(crate) enum Descriptor {
    Item(Site),
    File { route: FileRoute, path: String },
    Crate(String),
    Unresolved(String),
}

/// Kinds for which the loader can recover a declaration from its source.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub(crate) enum ItemKind {
    Function = 1,
    Struct = 2,
    Enum = 3,
    Union = 4,
    Trait = 5,
    Alias = 6,
    Const = 7,
    Static = 8,
}

/// A path as the VFS stores it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub(crate) enum FileRoute {
    Real,
    Virtual,
}

/// A cfg-only site always names its original real path.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub(crate) enum SiteRoute {
    Ordinary(FileRoute),
    Gated,
}

/// The payload distinguishes written, expanded, and synthesized definitions.
/// An expansion always has at least one offset; a derived method carries its member name.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub(crate) enum Origin {
    Written,
    Expanded { first: u32, rest: Vec<u32> },
    Derived { member: String, chain: Vec<u32> },
}

/// A portable site; the crate root disambiguates files shared by several crates.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub(crate) struct Site {
    pub(super) kind: ItemKind,
    pub(super) route: SiteRoute,
    pub(super) path: String,
    pub(super) place: String,
    pub(super) origin: Origin,
    pub(super) krate: String,
}

impl Origin {
    #[instrument(level = "trace", skip(chain))]
    pub(super) fn expanded(chain: Vec<u32>) -> Self {
        let mut chain = chain.into_iter();
        match chain.next() {
            Some(first) => Self::Expanded {
                first,
                rest: chain.collect(),
            },
            None => Self::Written,
        }
    }

    #[instrument(level = "trace", skip(self, member))]
    pub(super) fn derived(self, member: String) -> Self {
        Self::Derived {
            member,
            chain: self.chain().collect(),
        }
    }

    #[instrument(level = "trace", skip(self))]
    fn chain(&self) -> impl Iterator<Item = u32> + '_ {
        let (first, rest) = match self {
            Self::Written => (None, &[][..]),
            Self::Expanded { first, rest } => (Some(*first), &rest[..]),
            Self::Derived { chain, .. } => (None, &chain[..]),
        };
        first.into_iter().chain(rest.iter().copied())
    }
}

impl Descriptor {
    #[instrument(level = "trace", skip(self))]
    pub(crate) fn text(&self) -> String {
        match self {
            Self::Item(site) => site.text(),
            Self::File { route, path } => {
                let route = match route {
                    FileRoute::Real => "real",
                    FileRoute::Virtual => "virtual",
                };
                format!("file|{route}|{path}")
            }
            Self::Crate(path) => format!("crate|{path}"),
            Self::Unresolved(text) => text.clone(),
        }
    }
}

impl From<String> for Descriptor {
    #[instrument(level = "trace", skip(text))]
    fn from(text: String) -> Self {
        let parsed = if let Some(path) = text.strip_prefix("crate|") {
            Some(Self::Crate(path.to_owned()))
        } else if let Some(rest) = text.strip_prefix("file|") {
            rest.split_once('|').and_then(|(route, path)| {
                let route = match route {
                    "real" => FileRoute::Real,
                    "virtual" => FileRoute::Virtual,
                    _ => return None,
                };
                Some(Self::File {
                    route,
                    path: path.to_owned(),
                })
            })
        } else {
            Site::parse(&text).map(Self::Item)
        };
        // Do not normalize a stored key into a different key. Unknown, malformed,
        // and noncanonical text remains distinct and cannot resolve to a declaration.
        parsed
            .filter(|value| value.text() == text)
            .unwrap_or(Self::Unresolved(text))
    }
}

impl From<Descriptor> for String {
    #[instrument(level = "trace", skip(value))]
    fn from(value: Descriptor) -> Self {
        value.text()
    }
}

impl std::fmt::Display for Descriptor {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str(&self.text())
    }
}

impl Site {
    #[instrument(level = "trace", skip(text))]
    fn parse(text: &str) -> Option<Self> {
        let mut parts = text.splitn(7, '|');
        let kind = match parts.next()? {
            "1" => ItemKind::Function,
            "2" => ItemKind::Struct,
            "3" => ItemKind::Enum,
            "4" => ItemKind::Union,
            "5" => ItemKind::Trait,
            "6" => ItemKind::Alias,
            "7" => ItemKind::Const,
            "8" => ItemKind::Static,
            _ => return None,
        };
        let route = match parts.next()? {
            "real" => SiteRoute::Ordinary(FileRoute::Real),
            "virtual" => SiteRoute::Ordinary(FileRoute::Virtual),
            "gated" => SiteRoute::Gated,
            _ => return None,
        };
        let place = parts.next()?.to_owned();
        let chain = parts.next()?;
        let chain = if chain.is_empty() {
            Vec::new()
        } else {
            chain
                .split(',')
                .map(str::parse)
                .collect::<Result<Vec<u32>, _>>()
                .ok()?
        };
        let member = parts.next()?;
        let origin = if member.is_empty() {
            Origin::expanded(chain)
        } else {
            Origin::Derived {
                member: member.to_owned(),
                chain,
            }
        };
        Some(Self {
            kind,
            route,
            place,
            origin,
            krate: parts.next()?.to_owned(),
            path: parts.next()?.to_owned(),
        })
    }

    #[instrument(level = "trace", skip(self))]
    fn text(&self) -> String {
        let route = match self.route {
            SiteRoute::Ordinary(FileRoute::Real) => "real",
            SiteRoute::Ordinary(FileRoute::Virtual) => "virtual",
            SiteRoute::Gated => "gated",
        };
        let chain = self
            .origin
            .chain()
            .map(|offset| offset.to_string())
            .collect::<Vec<_>>()
            .join(",");
        let member = match &self.origin {
            Origin::Derived { member, .. } => member.as_str(),
            _ => "",
        };
        format!(
            "{}|{route}|{}|{chain}|{member}|{}|{}",
            self.kind as u8, self.place, self.krate, self.path
        )
    }
}
