//! Typed entity ids. Every id is a UUID v7, so ids sort by creation time.

use std::fmt;

pub use uuid::Uuid;

macro_rules! id_type {
    ($(#[$doc:meta])* $name:ident) => {
        $(#[$doc])*
        #[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord, sqlx::Type)]
        #[sqlx(transparent)]
        pub struct $name(pub Uuid);

        impl $name {
            /// A new, time-ordered (v7) id.
            #[allow(clippy::new_without_default)]
            pub fn new() -> Self {
                Self(Uuid::now_v7())
            }
        }

        impl fmt::Display for $name {
            fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                fmt::Display::fmt(&self.0.hyphenated(), f)
            }
        }
    };
}

id_type!(
    /// A registered library folder.
    LibraryId
);
id_type!(
    /// A model: a folder of parts, or a single printable file.
    ModelId
);
id_type!(
    /// A printable file (STL, 3MF, OBJ) belonging to a model.
    PartId
);
id_type!(
    /// A non-printable file inside a model folder (image, readme, ...).
    AssetId
);
id_type!(
    /// A tag (flat, case-insensitive).
    TagId
);
id_type!(
    /// A hand-picked list of models.
    CollectionId
);
id_type!(
    /// One print attempt of a model.
    AttemptId
);
id_type!(
    /// A photo attached to a print attempt.
    PhotoId
);
id_type!(
    /// A filament product you can buy again (brand, material, colour).
    FilamentId
);
id_type!(
    /// One physical spool of a filament.
    SpoolId
);
id_type!(
    /// Something that happened to a spool: weighed, used, adjusted, dried.
    SpoolEventId
);
id_type!(
    /// A printer you own (a device on the Printers page).
    PrinterId
);
id_type!(
    /// A maintenance job on one printer ("Lubricate the X rail").
    JobId
);
id_type!(
    /// One time a maintenance job was done.
    DoneId
);
id_type!(
    /// A reading of a printer's own print-hour counter.
    ReadingId
);

id_type!(
    /// A slicer config folder whose user presets are captured.
    PresetRootId
);
id_type!(
    /// One slicer user preset (a file in a slicer's config folder).
    PresetId
);
id_type!(
    /// One captured version of a slicer preset.
    PresetVersionId
);
id_type!(
    /// Something about slicer presets the user should look at.
    PresetAlertId
);

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ids_are_v7_and_sortable() {
        let a = ModelId::new();
        let b = ModelId::new();
        assert_eq!(a.0.get_version_num(), 7);
        assert!(a <= b);
    }
}
