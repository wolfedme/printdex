-- Paths a scan could not index (a name that is not UTF-8, a folder it was not
-- allowed to read), so the app can list them. `path` is the lossy display
-- form, relative to the library root. A full scan replaces a library's rows;
-- a subtree scan replaces the rows under its subtrees.
CREATE TABLE scan_skips (
    library_id INTEGER NOT NULL REFERENCES libraries (id) ON DELETE CASCADE,
    path TEXT NOT NULL,
    reason TEXT NOT NULL,
    PRIMARY KEY (library_id, path)
) WITHOUT ROWID;
