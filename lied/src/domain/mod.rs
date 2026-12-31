//! Domain entities and their repository (sqlx) functions.
//!
//! Each submodule owns one entity from the docs/design.md data model: the wire
//! (`camelCase`) struct plus the `sqlx::query!`/`query_as!` functions that
//! read/write it. Phase-1 item 2 introduced `instrument`; item 4 (auth)
//! added `user`, `app_password`, and `audit_log`. Item 5 (issue #5) added
//! `organization` and `membership`. Item 6 (issue #6) adds `work`,
//! `arrangement`, `voice`, and `tag` (the latter also owns the
//! `arrangement_tag` join). Later items add the rest.
//!
//! # Guarded writes
//!
//! Every update/delete behind an `If-Match` check takes an
//! `expected_version: Option<i64>` — the caller's ETag, the row's
//! millisecond `updated_at` ([`crate::listing::version_of`]). With `Some`,
//! the statement itself requires
//! `floor(extract(epoch FROM updated_at) * 1000)::bigint = $version` (a
//! cascade locks the row at that version first), so two writers holding one
//! ETag cannot both pass a read-time check and both write (issue #64). A
//! write that matches nothing reports no row (`None` / `false`), exactly as
//! for a missing one; the caller tells the two apart
//! ([`crate::listing::stale_or_gone`]). `None` writes unconditionally:
//! fixtures, and console buttons that carry no version.

/// Define an enum stored as `text` + `CHECK` (CLAUDE.md, Implementation
/// conventions) from its stored values, which are also its wire values: the
/// one list behind the Rust type, the JSON, the OpenAPI `enum`, and reading
/// the column. Bind it as `value.as_str()`; read it with
/// `column as "column: TheEnum"` or `row.try_get`. A stored value outside the
/// list (the CHECK and this list have drifted) is a decode error.
///
/// The value is captured as `tt`, not `literal`: a `literal` fragment reaches
/// the derives wrapped in a group, which utoipa does not look into, and the
/// contract would silently list the Rust variant names.
macro_rules! text_enum {
    (
        $(#[$meta:meta])*
        pub enum $name:ident {
            $($(#[$variant_meta:meta])* $variant:ident = $text:tt),+ $(,)?
        }
    ) => {
        $(#[$meta])*
        #[derive(
            Debug, Clone, Copy, PartialEq, Eq, Hash,
            serde::Serialize, serde::Deserialize, utoipa::ToSchema,
        )]
        pub enum $name {
            $($(#[$variant_meta])* #[serde(rename = $text)] $variant),+
        }

        impl $name {
            /// Every value, in declaration order.
            pub const ALL: &'static [$name] = &[$($name::$variant),+];

            /// The stored and wire form.
            pub fn as_str(&self) -> &'static str {
                match self {
                    $($name::$variant => $text),+
                }
            }

            /// The value `input` names exactly, if any.
            pub fn parse(input: &str) -> Option<$name> {
                Self::ALL.iter().copied().find(|v| v.as_str() == input)
            }

            /// "must be one of: …", for refusing an unknown value.
            pub fn expected() -> String {
                let values: Vec<&str> = Self::ALL.iter().map(|v| v.as_str()).collect();
                format!("must be one of: {}", values.join(", "))
            }
        }

        impl std::fmt::Display for $name {
            fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
                f.write_str(self.as_str())
            }
        }

        impl sqlx::Type<sqlx::Postgres> for $name {
            fn type_info() -> sqlx::postgres::PgTypeInfo {
                <str as sqlx::Type<sqlx::Postgres>>::type_info()
            }

            fn compatible(ty: &sqlx::postgres::PgTypeInfo) -> bool {
                <str as sqlx::Type<sqlx::Postgres>>::compatible(ty)
            }
        }

        impl<'r> sqlx::Decode<'r, sqlx::Postgres> for $name {
            fn decode(
                value: sqlx::postgres::PgValueRef<'r>,
            ) -> Result<Self, sqlx::error::BoxDynError> {
                let text = <&str as sqlx::Decode<sqlx::Postgres>>::decode(value)?;
                Self::parse(text).ok_or_else(|| {
                    format!("{text:?} is not a {}", stringify!($name)).into()
                })
            }
        }
    };
}
pub(crate) use text_enum;

pub mod access;
pub mod app_password;
pub mod arrangement;
pub mod audit_log;
pub mod bulk_assign;
pub mod collection;
pub mod collection_item;
pub mod collection_section;
pub mod coverage;
pub mod file;
pub mod global_annotation;
pub mod instrument;
pub mod membership;
pub mod organization;
pub mod part_assignment;
pub mod tag;
pub mod user;
pub mod voice;
pub mod work;

/// What an update does to one nullable field: leave it, or replace it (with
/// `Set(None)` clearing it). The domain-side form of a PATCH field that
/// tells *omitted* apart from `null`; a request's `Option<Option<T>>`
/// converts straight into it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Change<T> {
    /// Leave the stored value as it is.
    Keep,
    /// Replace it — `None` clears it.
    Set(Option<T>),
}

impl<T> Change<T> {
    /// The value this change leaves behind, given the current one.
    pub fn apply(self, current: Option<T>) -> Option<T> {
        match self {
            Change::Keep => current,
            Change::Set(value) => value,
        }
    }
}

/// Omitted (`None`) keeps; present (`Some(v)`, where `v` may be `None` for an
/// explicit `null`) sets.
impl<T> From<Option<Option<T>>> for Change<T> {
    fn from(field: Option<Option<T>>) -> Self {
        match field {
            None => Change::Keep,
            Some(value) => Change::Set(value),
        }
    }
}
