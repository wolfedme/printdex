# Printdex desktop app, English.
# Counts come in twice: $count (a number, for plural rules) and $n (the
# number already formatted with digit grouping, for display).

app-title = Printdex
window-minimize = Minimize
window-maximize = Maximize
window-restore = Restore
window-close = Close
app-opening = Opening your library…
app-open-failed = Printdex could not open its data folder at { $path }.

## The screen when the data folder doesn't open
boot-too-new-title = Made by a newer Printdex
boot-too-new = This data folder was last used by a newer Printdex. Update Printdex to open it; nothing was changed.
boot-corrupt-title = The database is damaged
boot-corrupt = Printdex's database in { $path } is damaged.
boot-read-only-title = The data folder is read-only
boot-read-only = Printdex can't write to { $path }. Check the folder's permissions.
boot-disk-full-title = The disk is full
boot-disk-full = The disk holding { $path } is full. Free some space, then try again.
boot-already-running-title = Printdex is already open
boot-already-running = Printdex is already open on { $path }. Close the other window, then try again.
boot-other-title = Printdex couldn't start
boot-set-aside = Set it aside and start fresh
boot-try-again = Try again
boot-show-folder = Show folder
boot-set-aside-done = Started fresh. The damaged database is kept at { $path }. If you have a data backup, restore it from Settings › Backup.

sidebar-libraries = Libraries
sidebar-all-models = All models
sidebar-add-library = Add library
sidebar-scanning = Scanning { $library }
sidebar-scan-listing = Listing files…
sidebar-scan-progress = { $done } of { $total } files
scan-done-first = { $count ->
    [0] No models found in { $library } yet. Printdex looks for STL, 3MF and OBJ files.
    [one] Found 1 model in { $library } in { $time }
   *[other] Found { $n } models in { $library } in { $time }
}
scan-done-same = { $library } is up to date. Checked { $count ->
    [one] 1 file
   *[other] { $n } files
} in { $time }.
scan-done-changed = { $library } rescanned in { $time }: { $changes }
scan-change-new = { $n } new
scan-change-moved = { $count ->
    [one] 1 moved with everything you wrote
   *[other] { $n } moved with everything you wrote
}
scan-change-back = { $n } back
scan-change-missing = { $n } missing
scan-skipped = { $count ->
    [one] 1 file skipped.
   *[other] { $n } files skipped.
}
scan-skipped-library = { $count ->
    [one] 1 file skipped
   *[other] { $n } files skipped
}
scan-skipped-more = And { $n } more.
scan-skip-non-utf8 = The name is not valid text
scan-skip-unreadable = Printdex could not read it

toolbar-search = Search models
toolbar-rescan = Rescan

section-loose = In { $name }
section-count = { $count ->
    [one] 1 model
   *[other] { $n } models
}
section-fold = Fold
section-unfold = Unfold
toolbar-group-by-folder = Group by folder

pane-parts = { $count ->
    [one] 1 part
   *[other] { $n } parts
}

status-models = { $count ->
    [one] 1 model
   *[other] { $n } models
}
status-libraries = { $count ->
    [one] 1 library
   *[other] { $n } libraries
}
status-measuring = Measuring sizes · { $n } left
status-key-search = Search
status-key-move = Move
status-key-clear = Clear
status-key-open-model = Open
status-key-back = Back to library
status-key-shortcuts = All keys
status-key-back-queue = Back to queue
status-key-part = Part
status-key-open-file = Open file

model-show-in-folder = Show in folder
model-open = Open
model-open-in = Open in { $app }
model-open-default = Open with default app
model-open-choose = Choose app for { $format } files…
model-parts = Parts
model-parts-summary = { $count ->
    [one] 1 file
   *[other] { $n } files
} · { $size }
model-parts-count = { $count ->
    [one] 1 part
   *[other] { $n } parts
}
model-other-files = Other files
model-files = Files
model-sliced-files = Sliced
model-sliced-gcode = G-code
model-sliced-3mf = Sliced 3MF
model-sliced-open = Open in slicer
model-details = Details
model-detail-library = Library
model-detail-folder = Folder
model-detail-parts = Parts
model-detail-size = Total size
model-detail-added = Added
model-detail-added-on = Added { $date }
model-detail-kind = Kind
model-kind-folder = Folder of files
model-kind-file = Single file
model-missing-title = This model is no longer in your library
model-missing-body = Its files were moved or deleted since the last scan.
model-missing-since = Missing since { $date }. Its files were moved or deleted outside Printdex. What you wrote about it is kept.
model-where-it-was = Show where it was
model-forget = Forget…
model-forget-confirm = Forget { $name }? Its tags, notes, recipe and print log are deleted. No files are touched.
model-forget-yes = Forget model

date-short = { $day } { $month } { $year }
month-1 = Jan
month-2 = Feb
month-3 = Mar
month-4 = Apr
month-5 = May
month-6 = Jun
month-7 = Jul
month-8 = Aug
month-9 = Sep
month-10 = Oct
month-11 = Nov
month-12 = Dec

empty-library-title = Add a folder with your models
empty-library-body = Printdex indexes your files where they are. Nothing is moved, renamed or uploaded.
empty-results-title = No models match “{ $query }”
empty-results-body = Try fewer or shorter words.
empty-filters-title = No models match these filters
empty-filters-body = Remove a filter to see more.
empty-clear-search = Clear search
empty-clear-filters = Clear filters
empty-failed-last-title = Nothing failed last time
empty-failed-last-body = No model’s latest print failed. When one does, it waits here until you log a print that works.
empty-never-printed-title = Every model here has been printed
empty-never-printed-body = Models you haven’t logged a print for show up here.
empty-missing-title = Nothing is missing
empty-missing-body = Every model is where Printdex last saw it.
empty-added-week-title = Nothing new this week
empty-added-week-body = Models first found in the last seven days show up here.
empty-favourites-title = No favourites yet
empty-favourites-body = Star a model to find it here.
empty-collection-title = This collection is empty
empty-collection-body = Select models in the library and choose Add to collection, or add one from its page.
empty-tag-title = No models have this tag
empty-tag-body = Open a model and press T to tag it.
empty-folder-title = No models in this folder yet
empty-folder-body = Printdex looks for STL, 3MF and OBJ files. Add some to the folder, then press Rescan.

error-library-overlaps = That folder overlaps the library at { $path }.
error-library-invalid = That folder can’t be added. Pick a folder that exists and has a readable name.
error-library-offline = The library folder at { $path } can’t be reached.
error-already-scanning = This library is already being scanned.
error-other = Something went wrong. Details are in the log.
error-cache-clear = The preview cache couldn’t be cleared. Details are in the log.
error-settings-save = Your settings couldn’t be saved. Details are in the log.
error-launch = The file couldn’t be opened. Details are in the log.

list-name = Name
list-folder = Folder
list-parts = Parts
list-added = Added

filter-add = Filter
filter-format = Format
filter-parts = Parts
filter-single = Single file
filter-multi = Multi-part
sort-label = Sort
sort-name = Name
sort-recent = Recently added
header-models = { $count ->
    [one] 1 model
   *[other] { $n } models
}
header-match = { $shown } of { $total } models match

sidebar-settings = Settings
sidebar-filament = Filament
sidebar-filament-tip = Your spools and how much is left
sidebar-printers = Printers
sidebar-printers-tip = Your printers and their maintenance
sidebar-presets = Presets
sidebar-presets-tip = Slicer presets and their history
sidebar-presets-attention = Presets were deleted or left behind
sidebar-printers-due = { $n ->
    [one] 1 maintenance job due
   *[other] { $n } maintenance jobs due
}
sidebar-filament-low = { $n ->
    [one] 1 filament to reorder
   *[other] { $n } filaments to reorder
}

settings-title = Settings
settings-libraries = Libraries
settings-libraries-body = Folders Printdex catalogues. Model files change only when you rename, move or trash them, and those can be undone.
settings-col-library = Library
settings-col-status = Status
settings-col-models = Models
settings-status-ok = Up to date
settings-status-scanning = Scanning { $done } / { $total }
settings-status-listing = Scanning
settings-rescan = Rescan
settings-rename = Rename
settings-remove = Remove
settings-remove-confirm = Remove { $name } from Printdex? Your files stay where they are.
settings-remove-yes = Remove
settings-cancel = Cancel
settings-save = Save
settings-appearance = Appearance
settings-color-theme = Colour theme
settings-color-theme-body = Glass tint and accent. Status colours stay the same in every theme.
settings-mode = Theme
settings-mode-body = System follows your desktop’s light or dark setting.
settings-mode-system = System
settings-mode-light = Light
settings-mode-dark = Dark
settings-translucency = Translucency
settings-translucency-body = Frosted glass panes over a blurred desktop.
settings-translucency-unsupported = Your desktop can’t blur windows, so Printdex stays solid.
settings-translucency-restart = Takes effect the next time Printdex starts.
settings-translucency-auto = Automatic
settings-translucency-off = Off
settings-title-bar = Printdex title bar
settings-title-bar-body = Use Printdex’s own title bar with its window buttons. Off uses your system’s title bar.
settings-reduce-motion = Reduce motion
settings-reduce-motion-body = No lifting or scaling. Colour fades stay.
settings-about = About
settings-storage = Storage
settings-data-on-share = Your Printdex data is on a network share. It works, but it is slower and only one computer should open it at a time.
settings-apps = Apps
settings-apps-body = Open models straight in your slicer. Pick an app per file type; Printdex hands it the files and nothing else.
settings-apps-format = { $format } files
settings-apps-default = The system's default app
settings-apps-chosen = { $app } · { $path }
settings-apps-choose = Choose…
settings-apps-reset = Use default
apps-choose = Choose an app
settings-cache-limit = Preview cache size
settings-cache-limit-body = Thumbnails are kept on this computer. When the cache is full, the ones you haven’t seen for longest go first.
settings-measure = Measure model sizes
settings-measure-body = While Printdex is idle, it works out how big each model is, so it can tell you what fits your printers. Turn this off to stop.
settings-cache = Preview cache
settings-cache-usage = { $used } of { $limit } used
settings-cache-measuring = Measuring…
settings-cache-clear = Clear cache
settings-version = Version
settings-data-folder = Data folder
settings-config-folder = Settings file
settings-licence = Licence
settings-licence-value = GPL-3.0. Printdex is free software.

theme-graphite = Graphite
theme-cobalt = Cobalt
theme-iris = Iris
theme-stone = Stone
theme-carbon = Carbon

sidebar-offline = Offline since { $time }
toolbar-retry = Retry
settings-status-offline = Offline since { $time }
settings-retry = Retry

## Previews
preview-rendering = Rendering preview
preview-too-large = Too large to preview
preview-unavailable = No preview
viewer-loading = Loading 3D preview
viewer-reset = Reset view
viewer-full-detail = Full detail
viewer-simplified = 3D preview simplified to { $shown }
viewer-unavailable = No 3D preview
status-key-turn = Drag to turn, Shift-drag to move, scroll to zoom
model-measured = { $x } × { $y } × { $z } mm
model-triangles = { $count ->
    [one] { $n } triangle
   *[other] { $n } triangles
}

## Organizing
sidebar-collections = Collections
sidebar-new-collection = Collection name
sidebar-collections-empty = No collections yet
sidebar-smart = Smart filters
sidebar-tags = Tags
sidebar-tags-empty = No tags yet
sidebar-tags-all = Show all { $count } tags
sidebar-tags-fewer = Show fewer tags
smart-never-printed = Never printed
smart-failed-last = Failed last time
smart-added-week = Added this week
smart-missing = Missing
smart-favourites = Favourites
header-tag = Tagged “{ $tag }”
sort-collection = Collection order
collection-rename = Rename collection
collection-delete = Delete collection
collection-delete-confirm = Delete this collection? Its models stay in your library.
collection-new = New collection…
collection-add-model = Add to collection
collection-remove-model = Remove from collection
action-save = Save
action-cancel = Cancel
model-tags = Tags
model-collections = Collections
model-source = Source
model-notes = Notes
tag-add = Tag
tag-remove = Remove tag
tag-placeholder = Add a tag
tag-hint = Enter adds the tag. Esc closes.
source-add = Add source link
source-edit = Edit source link
source-placeholder = https://…
notes-empty = No notes yet. Press N to write some.
notes-placeholder = What to remember about this model. Markdown works.
notes-edit = Edit notes
notes-key-save = Save
notes-key-cancel = Cancel
status-key-tag = Tag
status-key-notes = Notes
settings-sidecars = Sidecar files
settings-sidecars-body = Printdex can keep a small .printdex.toml file next to each model you tag, note or log. It holds what you wrote, so it travels with the folder and survives reinstalling. Apart from a tiny test file it removes right away (to check the folder can be written), Printdex never writes any other file into a library.
settings-sidecars-on = Writes .printdex.toml next to models you organize
settings-sidecars-off = Writes nothing into this library
settings-changes = Change detection
settings-changes-body = How Printdex notices files you add, move or delete outside the app. Local folders are watched; network shares are checked on a timer, because watching rarely works over the network.
change-auto = Automatic
change-watch = Watch for changes
change-every = Check every { $minutes } minutes
change-manual = Only when I refresh
kind-local = Local folder
kind-network = Network share
kind-removable = Removable drive
change-now-watch = { $kind }, watched for changes
change-now-every = { $kind }, checked every { $minutes } minutes
change-now-manual = { $kind }, checked only when you refresh
change-now-too-many = { $kind }, checking every { $minutes } minutes (too many folders to watch)
notice-sidecar-foreign = { $library } has notes and tags from another Printdex install. They were added to this one.
error-source-invalid = That link can’t be used. Use a web address starting with http:// or https://.
error-collection-exists = A collection with that name already exists.
error-collection-name = Collection names can’t be empty or longer than 80 characters.
error-tag-invalid = Tags can’t be empty or longer than 64 characters.
error-text-too-long = That text is too long to save.
error-disk-full = The disk holding { $path } is full. Free some space, then try again.
action-close = Close
status-key-log = Log a print
outcome-success = Success
outcome-partial = Partial
outcome-failed = Failed
chip-supports-none = No supports
chip-supports-normal = Supports
chip-supports-tree = Tree supports
supports-none = None
supports-normal = Normal
supports-tree = Tree
adhesion-none = None
adhesion-skirt = Skirt
adhesion-brim = Brim
adhesion-raft = Raft
recipe-title = Recipe
recipe-empty = No recipe yet. Write down the settings that work, or save one from a successful print.
recipe-write = Write recipe
recipe-edit = Edit recipe
recipe-from = from attempt { $n } · { $date }
recipe-required = Must match: { $fields }
recipe-orientation = Orientation
recipe-applies-to = Settings for
recipe-whole-model = Whole model
recipe-parts-caption = Pick a part to give it settings that differ from the rest.
recipe-part-caption = Only what differs for { $part }. Empty fields use the whole model's value.
recipe-part-clear = Same as whole model
recipe-suggest-from = from { $file }
recipe-suggest-body = Read from the newest sliced file. Keep it as the recipe, or write your own.
recipe-suggest-use = Use as recipe
log-title = Print log
log-count = { $count ->
    [one] { $n } attempt
   *[other] { $n } attempts
}
log-count-time = { $attempts } · { $time } logged
log-a-print = Log a print
log-edit-title = Edit attempt
log-empty = Nothing printed yet. Log a print to remember what worked and what didn’t.
log-attempt = Attempt { $n }
log-from-queue = Printed from the queue
log-show-earlier = { $count ->
    [one] Show { $n } earlier attempt
   *[other] Show { $n } earlier attempts
}
log-show-fewer = Show fewer
log-recipe-from-this = The recipe comes from this attempt.
log-save-recipe = Save as recipe
log-add-as-note = Add as note
log-add-note = Add note
log-note-placeholder = What to remember next time
log-note-hint = Added to the recipe notes for { $material ->
    [none] every material
   *[other] { $material }
}.
log-edit = Edit attempt
log-delete = Delete attempt
log-delete-confirm = Delete this attempt and its photos?
log-saved = Attempt { $n } saved
log-saved-with = { $saved }. { $extra }
log-saved-first-try = Printed on the first try.
log-saved-first-success = { $count ->
    [one] First success, after 1 try that didn’t work.
   *[other] First success, after { $n } tries that didn’t work.
}
log-saved-note-hint = “Add as note” on it keeps the fix in the recipe.
form-outcome = Outcome
form-outcome-keys = S, P or F
form-settings-folded = Same settings as the recipe
form-settings-change = Change
form-duration-hint = e.g. 2h 15m
form-duration-from-slicer = From the slicer's estimate
form-duration-from-last = Same as the last print
form-prefilled = Filled in from the recipe. Change what you did differently.
form-printer = Printer
form-date = Date
form-material = Material
form-filament = Filament
form-layer = Layer
form-nozzle = Nozzle
form-infill = Infill
form-bed = Bed
form-hotend = Hotend
form-walls = Walls
form-supports = Supports
form-adhesion = Adhesion
form-unset = Not set
form-as-model = As model
form-duration = Print time
form-notes = Notes
form-what-went-wrong = What went wrong
form-photo-add = Add photos, or drop them here
form-photo-pick = Choose photos
form-photo-filter = Images
form-required = Must match next time
form-recipe-notes = Notes
form-new-note = Add a note and press Enter
form-remove-note = Remove note
form-save-attempt = Save attempt
form-key-save = Save
form-error-range = { $field } must be between { $min } and { $max }.
form-error-number = { $field } must be a number.
form-error-outcome = Pick how it went: Success, Partial or Failed.
form-error-duration = Write the print time like 2h 15m, or in minutes.
form-error-date = Use a date like 2026-11-17, today or earlier.
form-error-photo = That photo can’t be added. Use PNG, JPEG or WebP.
form-error-photo-too-large = This photo is too large ({ $width } × { $height } pixels).
card-supports = Supports
card-printed = Printed { $n }×
list-last-print = Last print
filter-material = Material

## File actions
files-rename = Rename
files-move = Move to…
files-trash = Move to trash
files-read-only = This library is read-only
files-clear = Clear selection
files-selected = { $count ->
    [one] 1 model selected
   *[other] { $n } models selected
}
files-set-material = Set material
files-clear-material = No material
files-material-set = { $count ->
    [one] { $material } set on 1 model
   *[other] { $material } set on { $count } models
}
files-material-cleared = { $count ->
    [one] Material cleared on 1 model
   *[other] Material cleared on { $count } models
}
files-rename-title = Rename model
files-rename-yes = Rename
files-move-pick = Choose a folder in one of your libraries
files-move-where = { $folder } in { $library }
files-move-title = { $count ->
    [one] Move 1 model to { $where }?
   *[other] Move { $count } models to { $where }?
}
files-move-yes = Move
files-trash-title = { $count ->
    [one] Move 1 model to the trash?
   *[other] Move { $count } models to the trash?
}
files-trash-body = The files go to the system trash. Models you tagged, noted or printed stay under Missing with everything you wrote; the rest are forgotten.
files-trash-yes = Move to trash
files-and-more = { $count ->
    [one] , and 1 more
   *[other] , and { $count } more
}
files-renamed = Renamed to { $name }
files-moved = { $count ->
    [one] Moved { $name }
   *[other] Moved { $count } models
}
files-trashed = { $count ->
    [one] Moved { $name } to the trash
   *[other] Moved { $count } models to the trash
}
files-trashed-finder = { $count ->
    [one] Moved { $name } to the trash. Restore it from the Trash in Finder.
   *[other] Moved { $count } models to the trash. Restore them from the Trash in Finder.
}
files-moved-partial = Moved { $done } of { $count } models before it stopped. The rest stayed where they were.
files-renamed-partial = Renamed { $done } of { $count } models before it stopped. The rest kept their names.
files-trashed-partial = Moved { $done } of { $count } models to the trash before it stopped. The rest stayed where they were.
files-trashed-partial-finder = Moved { $done } of { $count } models to the trash before it stopped. Restore them from the Trash in Finder.
files-undone = Undone
files-undo = Undo
files-error-name = That name can't be used. Avoid / \ : * ? " < > | and names starting with a dot.
files-error-taken = Something named { $name } is already there.
files-error-has-links = This folder contains links, which Printdex can't move between drives.
files-error-offline = The destination folder can't be reached right now.
files-error-source-offline = The model's library can't be reached right now.
files-error-busy = The library is being scanned. Try again in a moment.
files-error-trash = The system trash can't be used for this folder.
files-error-no-trash = This system has no trash for { $library }. Nothing was deleted.
files-error-undo = There is nothing to undo.
files-error-gone = The model's files are no longer where Printdex saw them.
files-error-read-only = This library is read-only, so its files can't be changed from Printdex. Once the folder can be written to, press Rescan to check it again.
files-error-outside = That folder is not in one of your libraries.
files-error-other = The files could not be changed. Nothing was lost; see the log for details.

## Updates
updates-ask = Check for updates automatically? Printdex looks at its GitHub releases once a day and sends nothing about you or your library.
updates-yes = Check automatically
updates-not-now = Not now
updates-title = Updates
updates-auto = Check automatically
updates-auto-hint = Once a day, from Printdex's GitHub releases. Updates install only when you restart.
updates-prereleases = Include pre-releases
updates-prereleases-hint = Also update to test versions before they become a normal release. They may have rough edges.
updates-check-now = Check now
updates-idle = Not checked yet.
updates-checking = Checking for updates…
updates-up-to-date = Printdex is up to date.
updates-downloading = Downloading Printdex { $version }…
updates-ready = Printdex { $version } is ready to install.
updates-restart = Restart to update
updates-failed = Could not check for updates: { $error }
updates-unavailable = Updates come with the installed app. This copy wasn't installed with the Printdex installer, so it doesn't update itself.

## What's new
whats-new-title = What's new in Printdex { $version }
whats-new-new = New
whats-new-fixed = Fixed
whats-new-faster = Faster
whats-new-none = No release notes for this version.
whats-new-all = All release notes
whats-new-close = Got it
whats-new-button = What's new

## Report a bug
report-title = Report a bug
report-body = Opens a new issue on GitHub, or saves a file with logs you can send another way. Nothing is sent without you.
report-open-issue = Open a GitHub issue
report-save = Save diagnostics…
report-saved = Diagnostics saved
report-save-failed = Could not save diagnostics: { $error }
report-zip-filter = Zip archive

## Config files
settings-broken = Settings file was unreadable and was set aside
apps-broken = Apps file was unreadable and was set aside
settings-broken-kept = Settings file is unreadable and could not be set aside, so changes won't be saved this time
apps-broken-kept = Apps file is unreadable and could not be set aside, so changes won't be saved this time
settings-unreadable = Settings file can't be opened, so changes won't be saved this time
apps-unreadable = Apps file can't be opened, so changes won't be saved this time

## Backup (Settings › Backup and the sidebar line)
settings-backup = Backup
backup-body = Keep a copy of your library somewhere safe. Printdex backs up its own data (tags, collections, recipes, print log, photos and settings) on its own, and the model files of the libraries you pick.
backup-loading = Loading…
backup-dismiss = Dismiss
backup-empty-title = No backup yet
backup-empty-body = Pick a folder on another drive, an S3 bucket, a WebDAV, SFTP or FTPS server. Snapshots are deduplicated and compressed, so later backups only send what changed.
backup-set-up = Set up backup
backup-where = Where backups go
backup-where-body = A folder can be a USB drive or a mounted network share.
backup-kind-folder = Folder
backup-kind-s3 = S3
backup-kind-webdav = WebDAV
backup-kind-sftp = SFTP
backup-kind-ftps = FTPS
backup-ftps-tls = Encryption
backup-ftps-explicit = Explicit TLS
backup-ftps-implicit = Implicit TLS
backup-ftps-tls-hint = Most servers use explicit TLS on port 21. Implicit TLS usually runs on port 990.
backup-ftps-folder-hint = Your home folder when empty
backup-ftps-untrusted = This computer doesn’t trust the server’s certificate. That’s normal for a self-signed certificate on your own server. Trust it only if this fingerprint matches the one your server shows:
backup-ftps-trust = Trust this certificate
backup-ftps-trusted = Trusted certificate
backup-ftps-forget = Forget
backup-field-folder = Folder
backup-field-endpoint = Endpoint
backup-field-bucket = Bucket
backup-field-region = Region
backup-field-prefix = Folder in bucket
backup-field-key-id = Access key ID
backup-field-secret-key = Secret access key
backup-field-url = WebDAV address
backup-field-user = User name
backup-field-password = Password
backup-field-host = Server
backup-field-port = Port
backup-field-remote-folder = Folder on server
backup-field-key-file = Private key
backup-key-agent = Uses your ssh agent when empty
backup-field-passphrase = Passphrase
backup-field-passphrase2 = Repeat passphrase
backup-choose = Choose…
backup-pick-folder = Choose a backup folder
backup-pick-key = Choose a private key
backup-test = Test connection
backup-testing = Testing…
backup-test-ok = Connected. Printdex can write here.
backup-test-existing = Connected. A Printdex backup is already here and the passphrase opens it; new snapshots join it.
backup-encrypt = Encrypt backups
backup-encrypt-body-folder = Off is fine for a drive you keep at home. Turn it on if the drive could be lost or shared.
backup-encrypt-body-remote = Recommended: the server only ever sees encrypted data.
backup-ack = I understand that a lost passphrase can’t be recovered, and neither can the backup.
backup-remember = Remember on this computer
backup-no-keyring = This computer has no credential store, so Printdex asks again after a restart.
backup-not-remembered = Your password or passphrase couldn’t be stored on this computer, so Printdex will ask again after a restart. Check that your system’s password store, such as KWallet or GNOME Keyring, is set up and unlocked.
backup-models = Model files
backup-models-body = Model files can be large. Network shares are often backed up by the NAS itself, so they start off.
backup-models-none = Add a library first.
backup-estimate = About { $size }
backup-models-confirm = The first backup uploads about { $size }. Later ones only send changes.
backup-models-yes = Back up models
backup-need-fields = Fill in where backups go.
backup-need-secret = Enter the password or secret key.
backup-need-passphrase = Choose a passphrase.
backup-passphrase-mismatch = The passphrases don’t match.
backup-need-ack = Confirm that you understand a lost passphrase can’t be recovered.
backup-save = Save
backup-saving = Checking…
backup-back = Back
backup-confirm-title = Back up model files now?
backup-confirm-body = About { $size } from { $count ->
    [one] one library
   *[other] { $count } libraries
} will be uploaded to { $target }. Later backups only send changes.
backup-confirm-yes = Save and back up
backup-encrypted = Encrypted
backup-not-encrypted = Not encrypted
backup-passphrase-add = Add a passphrase
backup-passphrase-change = Change passphrase
backup-passphrase-add-body = From now on the backup only opens with this passphrase. Nothing is uploaded again. A copy someone made of it earlier still opens without it.
backup-passphrase-change-body = The backup then opens with the new passphrase instead of the old one. Nothing is uploaded again. A copy someone made of it earlier still opens with the old one.
backup-passphrase-save = Set passphrase
backup-passphrase-saving = Setting the passphrase…
backup-passphrase-busy = You can set it once the running backup is done.
backup-size = Uses { $size }
backup-last = Last backup { $time }
backup-never = Not backed up yet.
backup-now = Back up now
backup-running = Backing up { $what }…
backup-running-prune = Cleaning up old backup data…
backup-running-check = Checking the backup…
backup-starting = Starting the backup…
backup-finishing = Finishing the backup of { $what }…
backup-cancel = Cancel
backup-cancelling = Cancelling…
backup-cancelled = The backup was cancelled.
backup-remove = Stop backing up here
backup-remove-confirm = Stop backing up to this target? The backups already there stay.
backup-remove-yes = Stop
backup-removed-library = Removed library
backup-schedule = Schedule
backup-schedule-body = Printdex data is backed up a few minutes after you change something, and at least once a day.
backup-schedule-models = Model files
backup-schedule-models-body = Manual backs up models only on “Back up now”.
backup-daily = Daily
backup-weekly = Weekly
backup-manual = Manual
backup-limit = Upload limit
backup-limit-body = Keeps backups from filling your connection.
backup-limit-off = No limit
backup-history = History
backup-history-body = The last 50 backup jobs.
backup-history-empty = Nothing has run yet.
backup-run-data = Printdex data
backup-run-models = Models of { $library }
backup-run-prune = Clean-up
backup-run-check = Check
backup-result-ok = Done
backup-result-running = Running
backup-result-cancelled = Cancelled
backup-result-skipped = Skipped
backup-result-failed = Failed
backup-prompt-title-password = Printdex needs the password for your backup server
backup-prompt-title-key = Printdex needs the secret access key for your backup storage
backup-prompt-title-passphrase = Printdex needs your backup passphrase
backup-prompt-title-password-passphrase = Printdex needs your server password and backup passphrase
backup-prompt-title-key-passphrase = Printdex needs your secret access key and backup passphrase
backup-prompt-body = It isn’t stored on this computer, so backups are paused until you enter it.
backup-prompt-body-both = They aren’t both stored on this computer, so backups are paused until you enter them.
backup-unlock = Continue
backup-status-idle = Backup ready
backup-status-starting = Backing up…
backup-status-running = Backing up { $percent } %
backup-status-last = Last backup { $time }
backup-status-attention = Backup needs attention
backup-attn-data-stale = Printdex data hasn’t been backed up for 3 days.
backup-attn-models-stale = Models of { $library } haven’t been backed up for 14 days.
backup-attn-connect = Connect { $library }: its models haven’t been backed up for 14 days because it was offline.
backup-attn-unreachable = The backup target can’t be reached. Printdex keeps trying.
backup-attn-full = The backup target is full.
backup-attn-credentials = The backup target rejected the password or key.
backup-attn-passphrase = Backups are paused: the password or passphrase is missing or wrong.
backup-attn-check = The last check found problems in the backup. Details are in the history.
backup-error-passphrase = That passphrase doesn’t open the backup.
backup-error-credentials = The target rejected the password or key.
backup-error-unreachable = The target can’t be reached. Check the address and your connection.
backup-error-full = The target is full.
backup-error-read-only = Printdex can’t write to the target.
backup-error-invalid = Those target settings can’t be used.
backup-error-untrusted-cert = This computer doesn’t trust the server’s certificate.
backup-error-unsupported = This kind of target isn’t available on this system.
backup-error-not-configured = No backup target is set up.
backup-error-secrets = Enter the missing password or passphrase first.
backup-error-no-repository = There is no Printdex backup at that target.
backup-error-snapshot = That snapshot no longer exists.
backup-error-check = The check found problems in the backup.

## Restore
restore-start = Restore from backup
restore-title = Restore from backup
restore-body = Where are your backups? Printdex lists the points in time it finds there.
restore-encrypted = The backup is encrypted
restore-encrypted-body = Turn on if you set a passphrase when you set up backups.
restore-find = Find backups
restore-finding = Looking…
restore-none-found = No Printdex backups were found there.
restore-pick-title = Pick a point in time
restore-pick-body = Newest first. Your tags, collections, recipes, print log, photos and settings come back as they were then.
restore-this-computer = This computer
restore-other-computer = Another computer
restore-snapshot-size = { $files ->
    [one] one file
   *[other] { $files } files
} · { $size }
restore-replaces = This replaces Printdex’s data on this computer. The current data is kept aside for 30 days.
restore-other-warning = This backup came from another computer.
restore-go = Restore
restore-restoring = Restoring…
restore-replaced-title = Data replaced by a restore
restore-replaced-body = The restore on { $date } replaced your previous Printdex data ({ $size }). It is kept until { $until } in case the restored data is missing something, then removed automatically.
restore-replaced-looks-right = Restored data looks right, remove it now
restore-replaced-confirm = Remove the replaced data? This can’t be undone.
restore-replaced-remove = Remove
restore-replaced-keep = Keep it
restore-done-title = Restored
restore-done-body = Printdex restarts to finish. Afterwards it asks where each library lives now.
restore-restart = Restart Printdex
restore-where = Where is { $library } now?
restore-where-body = It was at { $path }.
restore-where-pick = Where is { $library } now?
restore-relinking = Scanning…
restore-here = It’s already here
restore-files = Restore files from backup
restore-files-pick = Restore the files of { $library } into…
restore-skip = Skip for now
restore-model = Restore from backup…
restore-model-title = Restore from backup
restore-close = Close
restore-model-loading = Looking for backups of this model…
restore-model-none = No backup holds this model yet.
restore-model-comparing = Comparing with the files here…
restore-model-same = The files here match this backup.
restore-file-changed = Changed
restore-file-missing = Missing
restore-model-trash = Files that differ go to the trash first; nothing is overwritten.
restore-model-done = { $count ->
    [one] Restored one file.
   *[other] Restored { $count } files.
}
restore-model-here = Restore here
restore-model-elsewhere = Restore to another folder…
restore-model-pick = Restore a copy into…

## Sync

settings-sync = Sync
settings-presets = Presets
sync-body = Keep tags, collections, notes, recipes and the print log the same on all your computers. Model files are never copied: share them with your NAS, Syncthing or Dropbox.
sync-loading = Loading…
sync-on = Sync
sync-on-body = Off keeps your spaces and your data. Changes made meanwhile go out when you turn it back on.
sync-device = This device
sync-device-body = How other computers name this one.
sync-device-save = Save
sync-spaces = Spaces
sync-spaces-body = A space is the folder where your computers leave their changes for each other.
sync-empty-title = Not syncing yet
sync-empty-body = Put a space inside a library that every computer opens from your NAS, or in another place (a shared folder, S3, WebDAV, SFTP or FTPS) when each computer has its own copy of the files.
sync-add = Add space
sync-now = Sync now
sync-syncing = Syncing…
sync-kind-library = Inside a library
sync-kind-target = Another place
sync-kind-library-body = Every computer opens this library from the same NAS share. The space sits in its .printdex folder.
sync-kind-target-body = Each computer has its own copy of the files. The space can be a shared folder, an S3 bucket, or a WebDAV, SFTP or FTPS server.
sync-where = Where the space goes
sync-library = Library
sync-library-first = Library to sync first
sync-need-library = Pick a library.
sync-need-fields = Fill in where the space goes.
sync-ack = I understand that a lost passphrase can’t be recovered: this space’s data can only be read with it.
sync-pick-folder = Choose a folder for the space
sync-encrypt = Encrypt the space
sync-encrypt-body-library = Off is fine on your own NAS. Every computer needs the passphrase once.
sync-encrypt-body-target = Recommended: the place only ever sees encrypted data. Every computer needs the passphrase once.
sync-joining = This space is encrypted. Enter the passphrase it was set up with.
sync-save = Add space
sync-saving = Adding…
sync-kind-label-library = library space
sync-encrypted = Encrypted
sync-locked = Locked
sync-unlock = Enter passphrase
sync-unlock-body = This computer doesn’t have the passphrase of { $space }.
sync-unlock-confirm = Unlock
sync-last = Synced { $ago }
sync-last-never = Not synced yet
sync-last-error = Last try failed: { $error }
sync-libraries = Libraries
sync-libraries-none = No library syncs through this space yet.
sync-library-pair = { $local } ↔ { $remote }
sync-link = Link a library
sync-unlink = Stop syncing
sync-devices = Devices
sync-device-this = { $name } (this device)
sync-device-seen = { $name } · seen { $ago }
sync-forget = Forget
sync-forget-hint = A device can be forgotten after 30 days without syncing.
sync-forget-confirm = Forget { $name }? Its changes stay; its folder in the space is removed.
sync-forget-yes = Forget device
sync-parked = { $count ->
    [one] 1 model from another computer isn’t on this one
   *[other] { $n } models from other computers aren’t on this one
}
sync-parked-show = Show
sync-parked-hide = Hide
sync-parked-body = Their data waits here and arrives as soon as a scan finds them.
sync-parked-from = from { $device }
sync-remove = Leave space
sync-remove-confirm = Leave { $space }? This computer stops syncing through it. Your data here stays as it is.
sync-remove-yes = Leave space
sync-link-title = Link a library
sync-link-body = Pick the library on this computer and the one in the space it matches.
sync-link-local = On this computer
sync-link-remote = In the space
sync-link-new = Add it as a new library
sync-link-suggested = same models
sync-link-from = from { $device }
sync-link-confirm = Link
sync-link-linking = Linking…
sync-link-none = Every library here already syncs through this space.
sync-this-library = Sync this library…
sync-status-off = Sync off
sync-status-locked = Passphrase needed
sync-status-waiting = Waiting for { $space }
sync-status-synced = Synced { $ago }
sync-status-never = Not synced yet
sync-status-syncing = Syncing…
sync-pop-queued = { $count ->
    [0] Nothing waiting to go out
    [one] 1 changed model waiting to go out
   *[other] { $n } changed models waiting to go out
}
sync-pop-settings = Sync settings
sync-on-device = on { $device }
sync-edited-title = Edited elsewhere
sync-edited-body = These edits were made at the same time on two computers. The newer one was kept; here is the other.
sync-edited-notes = Notes
sync-edited-recipe = Recipe notes
sync-edited-attempt = Print notes
sync-edited-other = Text
sync-edited-meta = { $field } · on { $device }, { $time }
sync-edited-restore = Restore
sync-edited-copy = Copy
sync-edited-dismiss = Dismiss
sync-edited-copied = Copied
sync-error-passphrase = That passphrase doesn’t open this space.
sync-error-passphrase-needed = This space is encrypted: enter its passphrase.
sync-error-unreachable = The space can’t be reached right now. Printdex tries again on its own.
sync-error-read-only = Printdex can’t write to the space. Check that this computer may write there.
sync-error-newer = The space was set up by a newer Printdex. Update Printdex on this computer.
sync-error-already-linked = This library already syncs through that space.
sync-error-device-recent = That device synced too recently to be forgotten.
sync-error-damaged = A file in the space is damaged. Printdex skips it and keeps the rest.
ago-now = just now
ago-min = { $n } min ago
ago-hours = { $n } h ago
ago-days = { $n ->
    [one] 1 day ago
   *[other] { $n } days ago
}

crash-notice = Printdex closed unexpectedly last time.
crash-show = Show file
crash-report = Report a bug
crash-dismiss = Dismiss
task-stopped = { $task } stopped after repeated errors. Restart Printdex to try again.
disk-full = The disk holding { $path } is full. Printdex will keep your changes and finish writing once there is space.
task-sidecars = Saving sidecar files
task-thumbnails = Thumbnail rendering
task-monitor = Watching for changes
task-library-watch = Watching { $library } for changes
task-library-unknown = a removed library
task-backup = Scheduled backups
task-sync = Sync
task-presets = Slicer preset history

## Filament drawer

filament-title = Filament
filament-search = Search name, #12 or place
filament-all = All
filament-new = Add filament
filament-new-title = New filament
filament-edit-title = Edit filament
filament-add = Add filament
filament-save = Save
filament-cancel = Cancel
filament-close = Close
filament-delete = Delete
filament-today = today
filament-low-title = { $n ->
    [one] 1 filament to reorder
   *[other] { $n } filaments to reorder
}
filament-low-grams = { $left } g left, your rule says under { $rule } g
filament-low-spares = { $n ->
    [0] no unopened spool
    [one] 1 unopened spool
   *[other] { $n } unopened spools
}, your rule wants { $rule }
filament-shelf-sum = { $n ->
    [one] 1 spool
   *[other] { $n } spools
} · { $weight }
filament-no-spools = No spools
filament-show-used-up = { $n ->
    [one] Show 1 used-up spool
   *[other] Show { $n } used-up spools
}
filament-hide-used-up = Hide used-up spools
filament-left-of = { $left } g of { $net } g
filament-dried-ago = dried { $ago }
filament-never-dried = never dried
filament-opened = opened
filament-unopened = unopened
filament-used-up = used up
filament-weigh = Weigh
filament-dried-today = Dried today
filament-adjust = Adjust
filament-history = History
filament-edit-spool = Edit spool
filament-edit-filament = Edit filament
filament-add-spool = Add a spool
filament-mark-used-up = Mark used up
filament-back-on-hand = Back on hand
filament-delete-spool = Delete spool
filament-delete-filament = Delete filament
filament-delete-spool-confirm = Delete spool { $spool } and its history?
filament-delete-filament-confirm = Delete { $name } { $n ->
    [0] ?
    [one] and its spool?
   *[other] and its { $n } spools?
}
filament-weigh-title = Weigh { $spool }
filament-weigh-scale = On the scale
filament-weigh-left = Filament left
filament-weigh-scale-label = Scale reading
filament-weigh-left-label = Filament left
filament-weigh-minus-tare = Printdex takes off the empty spool ({ $g } g).
filament-weigh-needs-tare = Add the empty spool's weight under Edit spool first, or type the filament left.
filament-weigh-left-hint = Just the filament, without the spool.
filament-save-weight = Save weight
filament-adjust-title = Adjust grams
filament-adjust-grams = Used
filament-adjust-note = Why
filament-adjust-note-hint = Failed purge, test strip…
filament-adjust-hint = For filament used outside a logged print. A minus gives grams back.
filament-edit-spool-title = Edit spool { $spool }
filament-location = Where it is
filament-location-hint = Drawer, dry box, AMS slot 2
filament-net = Filament when new
filament-tare = Empty spool
filament-spools-to-add = Spools to add
filament-brand = Brand
filament-name = Name or colour
filament-material = Material
filament-color = Colour
filament-rule = Reorder warning
filament-rule-off = Off
filament-rule-grams = Under a weight
filament-rule-spares = Spare spools
filament-rule-off-hint = No warning for this filament.
filament-rule-grams-label = Warn under
filament-rule-grams-hint = Counts every spool of it you have.
filament-rule-spares-label = Keep unopened
filament-rule-spares-hint = Warns when fewer unopened spools are left.
filament-notes = Notes
filament-notes-hint = Temperatures, where you buy it
filament-event-weighed = Weighed
filament-event-used = Used by a print
filament-event-adjusted = Adjusted
filament-event-dried = Dried
filament-event-remove = Remove
filament-history-empty = Nothing yet. Weigh-ins, drying and prints show here.
filament-empty-title = Your drawer is empty
filament-empty-body = Add a filament and its spools. Printdex keeps track of grams left from your logged prints and weigh-ins, when each spool was dried, and when to reorder.
filament-no-match = No spools match
filament-clear-search = Clear search
filament-error-grams = Type whole grams, like 640.
filament-error-no-tare = This spool has no empty weight yet. Type the filament left instead.
filament-error-under-tare = That's less than the empty spool weighs.
filament-error-material = Pick a material.
filament-error-name = Give it a brand or a name.
filament-error-color = Use a colour like #2a2a30.
filament-error-count = Type a number from 1 to 50.
filament-error-in-use = Prints used this. Mark it used up instead.
form-spools = Filament used
form-spool-pick = Pick a spool
form-spool-wanted = No matching { $material } spool. Pick one
form-spool-add = Add a spool
form-spool-remove = Remove
form-spool-short = Needs { $need } g, about { $left } g left.
form-error-spool-grams = Type the grams used, like 84.
form-recipe-filament = Printed with
form-recipe-filament-none = No filament picked
form-sliced-file = Sliced file
form-sliced-plate = Plate
form-sliced-choose = Choose file…
form-sliced-none = None (use recipe)
recipe-fill-from = Fill from sliced file
recipe-fill-none = None
recipe-fill-caption = Fills only the empty fields below. Nothing you typed is replaced.
form-sliced-pick-title = Choose a sliced file
form-sliced-filter = Sliced files
form-sliced-from = from { $slicer }
form-sliced-stale = sliced { $date }
form-sliced-nothing = Nothing to fill in from this file
form-sliced-unreadable = This file can’t be read right now.
form-sliced-for = sliced for { $printer }
form-from-slicer = from slicer
form-recipe-says = recipe says { $value }
form-recipe-says-field = { $field }: recipe says { $value }
form-settings-folded-slicer = Settings from the sliced file
form-prefilled-slicer = Filled in from the sliced file. Change what you did differently.
filament-empty-q = empty?
filament-weigh-sum-scale = { $g } g on scale − { $tare } g spool = { $left } g left
filament-weigh-sum-left = { $was } g → { $left } g

## Usability fixes (2026-12)
model-back-tip = Back (Esc)
log-draft-kept = Draft kept. Press L to finish it.
files-add-tag = Add tag
files-tagged = { $count ->
    [one] Tagged 1 model “{ $tag }”
   *[other] Tagged { $count } models “{ $tag }”
}
files-tagged-none = Every model already had “{ $tag }”
files-collected = { $count ->
    [one] Added 1 model to { $collection }
   *[other] Added { $count } models to { $collection }
}

## Print queue: cards, keys and bulk
queue-button = Queue
queue-in-queue = In queue
queue-place = #{ $place }
queue-pill = In queue ·
favourite-add = Favourite
favourite-remove = Remove from favourites
queue-added = Added to queue · #{ $place }
queue-added-plain = Added to queue
queue-already-in = Already in the queue
queue-added-many = { $count ->
    [one] Added 1 to queue
   *[other] Added { $n } to queue
}
queue-already = { $count ->
    [one] 1 was already queued
   *[other] { $n } were already queued
}
queue-added-and-already = { $added } · { $already }
queue-saved = Queue entry saved
queue-not-undone = Not undone: the entry changed since
queue-removed = Removed from queue
queue-removed-name = Removed { $name } from the queue
queue-add-many = { $count ->
    [one] Add 1 to queue
   *[other] Add { $n } to queue
}
queue-pop-title-add = Add to print queue
queue-pop-title-edit = In the print queue
queue-pop-amount = How many
queue-pop-less = One fewer
queue-pop-more = One more
# Under How many once prints have counted off the entry.
queue-pop-printed = { $printed } printed so far · { $left } left
queue-pop-printed-done = { $printed } printed so far · done when you save
queue-pop-save = Save
queue-pop-remove = Remove from queue
queue-pop-cancel = Cancel
queue-pop-add = { $count ->
    [one] Add to queue
   *[other] Add { $n } prints to queue
}
queue-pop-place = Place in queue
queue-place-next = Next up
queue-place-end = At the end
queue-place-after = After…
queue-pop-after-tip = Choose the model it follows
queue-pop-after-none = Nothing else is in the queue to put it after.
queue-pop-parts = Parts
queue-pop-note = Note
queue-pop-note-placeholder = Optional
queue-pop-loading = Reading the queue…
files-favourite = Favourite
files-unfavourite = Unfavourite
files-key-tip = Key: { $key }
status-key-queue = Queue
status-key-favourite = Favourite

## Print queue: model page and Log a print
queue-header-add = Add to queue
queue-header-in = In queue · #{ $place }
queue-header-options = Queue options
queue-pane-title = In the queue
queue-pane-place = Place
queue-pane-once = One print
queue-pane-left = { $left } of { $wanted } left
queue-pane-parts = Parts
queue-pane-whole = Whole model
queue-pane-note = Note
queue-pane-edit = Edit
log-queue-line = Takes one off the queue ({ $left } of { $wanted } left)
log-recipe-tick = Save as recipe
log-recipe-tick-caption = This model has no recipe yet. These settings become it.
log-queue-only-success = Only a successful print counts.

## Print queue: the page
sidebar-queue = Print queue
sidebar-queue-tip = What to print next
queue-title = Print queue
queue-models = { $count ->
    [one] 1 model
   *[other] { $n } models
}
queue-prints = { $count ->
    [one] 1 print
   *[other] { $n } prints
}
queue-summary = { $models } · { $prints }
queue-summary-timed = { $models } · { $prints } · about { $time }
queue-group-timed = { $models } · { $prints } · { $time }
queue-sort-order = In order
queue-sort-material = By material
queue-up-next = Up next
queue-finish = Start now, done by { $time }
queue-finish-tomorrow = Start now, done tomorrow at { $time }
queue-finish-on = Start now, done { $date } at { $time }
queue-each = { $time } each
queue-open-slicer = Open in slicer
queue-log = Log a print
queue-skip = Skip for now
queue-skip-tip = Move it to second place
queue-move-up = Move up (Alt+↑)
queue-move-down = Move down (Alt+↓)
queue-remove = Remove from queue (Del)
queue-drag-tip = Drag to reorder
queue-col-place = #
queue-col-model = Model
queue-col-material = Material
queue-col-left = Left
queue-col-time = Time
queue-time-unknown = –
queue-no-material = No material set
queue-group-show-all = Show all { $n }
queue-parts = { $count ->
    [one] 1 part
   *[other] { $n } parts
}
queue-offline = Offline
queue-missing = Missing
queue-files-off = Its files can't be reached right now
queue-week = { $count ->
    [one] 1 printed from the queue this week
   *[other] { $n } printed from the queue this week
}
queue-show-done = Show done
queue-hide-done = Hide done
queue-done-on = Done { $date }
queue-done-today = Done today
queue-done-yesterday = Done yesterday
queue-again = Queue again
queue-stock = { $count ->
    [one] 1 spool in the drawer
   *[other] { $n } spools in the drawer
} · { $weight }
queue-stock-low = Low: { $have } in the drawer, about { $need } needed
queue-stock-none = No spools in the drawer
queue-time = Time I have
queue-time-any = Any
queue-time-under = Under { $time }
queue-loading = Reading the queue…
queue-empty-title = Nothing in the queue yet
queue-empty-action = Browse models
queue-empty-body = Press Q on a model, or its Queue button, to plan what to print next.
drawer-button = Queue · { $n }
drawer-button-show = Show the print queue beside the library
drawer-button-hide = Hide the print queue
drawer-close = Close the queue
drawer-empty-body = Drag a card here, or press Q on a model.
drawer-drop-here = Drop it here to queue it.
drawer-hint = Drop a card here to queue it. Open the full page for notes and parts.
drawer-remove = Remove from queue
drawer-open-page = Open full page
drawer-log-first = Log #1
drawer-log-tip = Log a print of { $name }
drawer-drag-many = { $count ->
    [one] { $n } model
   *[other] { $n } models
}
status-key-reorder = Reorder
status-key-remove = Remove

## Printers and maintenance

printers-title = Printers
printers-all = All printers
printers-add = Add printer
printers-add-named = Add “{ $name }”
printers-due-count = { $n ->
    [one] 1 job due
   *[other] { $n } jobs due
}
printers-unadded = “{ $name }” is in your print log { $n ->
    [one] once
   *[other] { $n } times
} but isn't added yet.
printers-empty-title = Keep your printers in shape
printers-empty-body = Add a printer and Printdex counts its print hours from your print log, then tells you when the nozzle, belts or bed need care.
printers-hours-title = Print hours
printers-hours = { $h } h
printers-hours-approx = ≈ { $h } h
printers-kg-since = { $kg } kg since added
printers-estimated = { $n ->
    [one] 1 print estimated
   *[other] { $n } prints estimated
}
printers-from-counter = from the counter on { $date }
printers-done = Done
printers-details = Details
printers-next-by-date = By date: { $jobs }
printers-rest = { $ok } OK · { $needed } when needed
printers-state-due = Due
printers-state-soon = Soon
printers-state-ok = OK
printers-state-when-needed = When needed
printers-left-hours = { $n ->
    [one] 1 h left
   *[other] { $n } h left
}
printers-over-hours = { $n ->
    [one] 1 h over
   *[other] { $n } h over
}
printers-left-days = { $n ->
    [one] 1 day left
   *[other] { $n } days left
}
printers-over-days = { $n ->
    [one] 1 day over
   *[other] { $n } days over
}
printers-left-kg = { $kg } kg left
printers-over-kg = { $kg } kg over
printers-every = Every { $what }
printers-every-hours = { $n } h
printers-every-days = { $n ->
    [one] day
   *[other] { $n } days
}
printers-every-kg = { $kg } kg
printers-or = {" or "}
printers-when-needed = When needed
printers-counter = Set hour counter
printers-new-job = New job
printers-rename = Rename
printers-reset = Reset to maker's list
printers-archive = Archive
printers-delete = Delete printer
printers-no-model = No model picked
printers-preset-updated = The maker's list for this model changed since you added it. Reset to see the new one.
printers-no-jobs = No maintenance jobs yet. Add one with New job.
printers-last-done = Last done { $date }
printers-never-done = Not done yet
printers-guide = Maker's guide
printers-done-earlier = Done on another day
printers-edit-job = Edit job
printers-remove-job = Remove job
printers-history = History
printers-history-empty = Nothing done yet.
printers-history-done = { $job }
printers-history-done-note = { $job }: { $note }
printers-history-reading = Hour counter set to { $h } h
printers-history-remove = Remove from history
printers-archived = Archived:
printers-unarchive = { $name }
printers-cancel = Cancel
printers-save = Save
printers-add-title = Add a printer
printers-name = Name
printers-model = Model
printers-model-search = Search models
printers-model-none = No list
printers-model-jobs = { $n ->
    [one] 1 job
   *[other] { $n } jobs
} from { $source }
printers-model-suggested = Printdex's suggestions
printers-model-none-hint = Starts with no jobs. Add your own.
printers-model-no-match = No known printer by that name
printers-last-maintained = Last maintained
printers-last-today = Today
printers-last-unknown = Don't know
printers-add-save = Add printer
printers-new-job-title = New maintenance job
printers-edit-job-title = Edit maintenance job
printers-job-title = What to do
printers-job-title-hint = Clean the nozzle
printers-job-how = How
printers-job-how-hint = Optional: a short how-to
printers-job-kind = Repeat
printers-job-scheduled = On a schedule
printers-job-hours = Print hours
printers-job-days = Days
printers-job-kg = Filament
printers-unit-days = days
printers-job-any = Due when the first of these is reached.
printers-job-source = Guide link
printers-done-earlier-title = When did you do “{ $job }”?
printers-done-date = Date
printers-done-note = Note
printers-done-note-hint = Optional
printers-done-save = Mark done
printers-counter-title = Set the hour counter
printers-counter-body = Type the total print hours your printer shows. Printdex counts on from there.
printers-counter-hours = Total print hours
printers-rename-title = Rename printer
printers-rename-rewrite = Also rename “{ $old }” in the print log
printers-delete-confirm = Delete { $name } and its maintenance history? Prints in the log stay.
printers-reset-confirm = Replace { $name }'s jobs with the maker's list? Your own jobs and edits go.
printers-remove-job-confirm = Remove “{ $job }” and its history?
printers-done-toast = { $job } marked done
printers-due-toast = { $job } is due on { $printer }
printers-due-toast-many = { $n } maintenance jobs are due
printers-error-name = Give the printer a name.
printers-error-taken = There's already a printer called { $name }.
printers-error-title = Say what to do.
printers-error-number = Type a number, or leave it empty.
printers-error-interval = Give at least one of print hours, days or filament.
printers-error-link = Links start with http:// or https://.
printers-error-date = Type a date like 2026-12-05.
printers-error-hours = Type the hours, like 1086.

## Presets page (slicer preset history)

presets-title = Presets
presets-all-slicers = All slicers
presets-kind-machine = Printer
presets-kind-filament = Filament
presets-kind-process = Process
presets-deleted = Deleted
presets-deleted-n = Deleted { $n }
presets-search = Search presets
presets-account-default = Not signed in
presets-account-bambu = Bambu Cloud account
presets-account-orca = OrcaCloud account
presets-col-name = Name
presets-col-based-on = Based on
presets-col-changed = Changed
presets-col-versions = Versions
presets-deleted-tag = deleted
presets-today = today
presets-today-at = Today { $time }
presets-yesterday-at = Yesterday { $time }
presets-date-at = { $date }, { $time }
presets-based-on = based on { $name }
presets-deleted-at = Deleted { $when }. Its history is kept.
presets-restore-version = Restore this version
presets-reveal = Reveal in folder
presets-restoring = Restoring…
presets-close-slicer = Close { $slicer } to restore
presets-tag-current = current
presets-tag-restored = restored
presets-tag-first = first seen
presets-settings-n = { $n ->
    [one] 1 setting
   *[other] { $n } settings
}
presets-no-changes = no changes
presets-more-changes = { $n ->
    [one] and 1 more change
   *[other] and { $n } more changes
}
presets-restore-all = Restore all { $n }
presets-dismiss = Dismiss
presets-review = Review
presets-restored = { $n ->
    [one] Restored 1 preset. Start the slicer to see it.
   *[other] Restored { $n } presets. Start the slicer to see them.
}
presets-alert-deleted = { $n ->
    [one] 1 { $slicer } preset was deleted
   *[other] { $n } { $slicer } presets were deleted
}
presets-alert-deleted-body = { $when }, { $account } · probably a cloud sync
presets-alert-left = { $n ->
    [one] 1 preset stayed behind in { $account }
   *[other] { $n } presets stayed behind in { $account }
}
presets-alert-left-body = { $slicer } now uses { $account }. Restore copies them there.
presets-alert-gone = { $slicer }'s config folder is gone
presets-alert-gone-body = since { $when }. Its history is kept.
presets-empty-title = No slicer presets yet
presets-empty-body = Printdex keeps a history of your own Bambu Studio and OrcaSlicer presets, so a cloud sync or a new computer can't lose them. None were found in the usual folders. Add the slicer's config folder in Settings.
presets-empty-action = Open Settings › Presets
presets-no-match-title = No presets match
presets-no-match-body = Try another filter or search.
presets-error-folder-gone = The slicer folder { $path } is gone. Reinstall the slicer or plug its drive back in, then restore.
presets-error-not-found = That preset version is no longer in the history.
presets-error-invalid = Printdex can't restore this preset: its { $what } isn't safe to write.
presets-add-folder-title = Choose a slicer config folder

settings-presets-title = Slicer presets
settings-presets-keep = Keep preset history
settings-presets-keep-body = Saves a version of your own Bambu Studio and OrcaSlicer presets each time they change. Data backups carry the history.
settings-presets-folders = Config folders
settings-presets-folders-body = Found by themselves, or added here. Turn one off to stop watching it.
settings-presets-add = Add folder…
settings-presets-which = Which slicer is { $path } for?
settings-presets-none = No slicer config folder found yet.
settings-presets-gone = Folder gone
settings-presets-count = { $n ->
    [one] 1 preset
   *[other] { $n } presets
}
settings-presets-choose = This history came from another computer. Pick the folder it belongs to here:
settings-presets-usage = History uses { $size }
settings-presets-keys-note = Printer presets can hold printer access codes and API keys. They go into data backups like everything else, so turn on backup encryption if your backups leave this computer.

printers-volume = Build volume
printers-volume-x = X
printers-volume-y = Y
printers-volume-z = Z
printers-volume-mm = mm
printers-volume-from-preset = from preset

# Fits my printer
filter-fits-on = Fits on
filter-fits-chip = Fits { $name }
header-unmeasured = · { $count ->
    [one] 1 not measured yet
   *[other] { $n } not measured yet
}
card-too-big = Too big
card-too-big-tip = Larger than every printer (largest side { $mm } mm)
card-partly-fits = Partly fits
model-fit-all = Fits all your printers
model-fit-fits-lead = Fits { $names }
model-fit-fits = fits { $names }
model-fit-partly-lead = Partly fits { $names }
model-fit-partly = partly fits { $names }
model-fit-too-big-lead = Too big for { $names }
model-fit-too-big = too big for { $names }
model-fit-sep = { " · " }
model-part-too-big = Too big for { $names }

## Settings › AI (AI print advice)
settings-ai = AI
settings-ai-body = Get suggested print settings from an AI model. Off until you pick one. Printdex sends measurements and text, never your model files.
ai-provider = Where the AI runs
ai-provider-body = A local model is free and stays on this computer. Online services need a key or a sign-in, and some of them are free.
ai-off = Off
ai-local = On this computer
ai-online = Online
ai-service = Service
ai-claude = Claude
ai-chatgpt = ChatGPT
ai-other = Other
ai-about-groq = Free key with a daily limit. Groq doesn't train on what you send.
ai-about-openrouter = Free models with a daily limit. Some of their providers may train on what you send; choose in OpenRouter's privacy settings.
ai-about-gemini = Free key with a daily limit. Google may train on what you send. In the EU, UK and Switzerland it doesn't, but asks for a key with billing turned on.
ai-about-mistral = Needs a Mistral plan or credits; free accounts can't be used here. Training can be turned off in Mistral's privacy settings.
ai-about-claude = Needs API credits. A Claude subscription doesn't cover other apps.
ai-about-chatgpt = Uses your paid ChatGPT plan and counts toward its limits. No key needed. Check ChatGPT's data settings for whether OpenAI may train on what you send.
ai-about-other = Any service or server that speaks the OpenAI API, such as LM Studio.
ai-chatgpt-sign-in = Continue with ChatGPT
ai-chatgpt-waiting = Finish signing in in your browser…
ai-chatgpt-known = Signs in as { $email } again.
ai-chatgpt-other = Use another account
ai-chatgpt-account = Signed in as { $email }
ai-chatgpt-using = Using ChatGPT plan
ai-chatgpt-usage = Manage usage
ai-chatgpt-sign-out = Sign out
ai-chatgpt-signing-out = Signing out…
ai-chatgpt-out-here = Signed out here, but OpenAI couldn't be told. You can also disconnect Printdex in ChatGPT's settings.
ai-chatgpt-models = Sign in to see your account's models.
ai-other-url = Address
ai-key-optional = API key (if needed)
ai-key-get = Get a key
ai-models-need-key = { $model } for now. Save a key to see the others.
ai-models-show = Show models
ai-models-empty = No models found here.
ai-other-pictures = Pictures go along only when the service says the model reads them.
ai-url = Ollama address
ai-local-help = Install Ollama from ollama.com, pull a model, and make sure it is running.
ai-model = Model
ai-model-vision = { $model } · reads pictures
ai-models-loading = Looking for models…
ai-models-none = Ollama has no models yet. Pull one, for example with “ollama pull gemma3”.
ai-models-retry = Look again
ai-key = API key
ai-key-save = Save key
ai-key-saved = API key saved
ai-key-forget = Forget key
ai-key-where = Saved in your system keychain, never in a file.
ai-sends = Measurements, settings, notes and pictures (if on) are sent to { $service } when you press a Suggest or Explain button.
ai-test = Test
ai-testing = Testing…
ai-test-ok = Works with { $model }
ai-pictures = Send pictures of the model
ai-pictures-body = Adds four rendered views when the model can read pictures. The files themselves never leave this computer.
ai-sent = What gets sent
ai-sent-none = Nothing sent yet. After your first suggestion, the exact request shows here.
ai-sent-show = Show the last request
ai-sent-hide = Hide
ai-error-off = AI is off. Pick a model in Settings › AI.
ai-error-no-key = No API key yet. Add one in Settings › AI.
ai-error-unreachable = Can't reach { $at }. Is it running?
ai-error-key = The API key was turned down. Check it in Settings › AI.
ai-error-model = The model “{ $model }” wasn't found.
ai-error-rate = Too many requests right now. Try again in a minute. If that doesn't help, a free key has reached its limit for today.
ai-error-signed-out = You're not signed in with ChatGPT. Sign in again in Settings › AI.
ai-error-declined = Not signed in: the sign-in was declined in the browser.
ai-error-no-plan-use = This ChatGPT account doesn't share its plan with Printdex. It needs a paid plan, and your OK when you sign in.
ai-error-plan-limit = Your ChatGPT plan's limit is reached. See “Manage usage” in Settings › AI.
ai-error-plan = { $service } needs a paid plan or credits for this key.
ai-error-refused = The AI declined to answer this one.
ai-error-bad-answer = The AI's answer didn't make sense. Try again.
ai-error-cancelled = Stopped.
ai-error-timeout = The AI took too long to answer.
ai-error-other = Something went wrong: { $error }
ai-suggest-title = Suggest settings
ai-suggest-body = Ask an AI for starting settings. It sees this model's measurements, your printers and past prints, and fills only what the recipe leaves empty.
ai-suggest = Suggest settings
ai-suggest-setup = Set up AI in Settings
ai-asking = Asking { $model }…
ai-cancel = Cancel
ai-retry = Try again
ai-dismiss = Dismiss
ai-use = Use suggestions
ai-suggested-by = Suggested by { $model }
ai-field-kept = Already in the recipe, kept as it is.
ai-supports-where = Supports where
ai-not-measured = Couldn’t measure { $parts }, so this rests on the rest of the model.
ai-ask-after = What should I change?
ai-try-next = Try these next
ai-saved-to-recipe = Saved to the recipe. Log a print starts from it.
## Model check
check-title = Model check
check-body = Measures this model for overhangs, bed contact, tall and narrow parts, and whether it fits your printers. Nothing leaves this computer.
check-run = Check model
check-running = Measuring…
check-clean = Nothing to watch out for: it prints as it lies.
check-supports = About { $pct } % overhangs as it lies; supports needed.
check-contact = Little of it touches the bed; a brim helps it stay put.
check-tall = Tall and narrow (about { $ratio }× its footprint); it may wobble.
check-turn = Turn { $turn }: overhangs drop to about { $pct } %.
check-turn-name = { $deg }° around { $axis }
check-too-big-scale = Too big for { $printers }; scale to { $pct } % or split it.
check-too-big-split = Too big for { $printers }; split it.
check-not-measured = Couldn't be measured.
check-show = Show
check-showing = Showing
check-as-is = As is
check-explain = Explain
check-again = Check again
check-explain-body = Ask an AI to explain the findings in plain words.

# Keyboard shortcuts sheet

keys-title = Keyboard shortcuts
keys-in-library = In the library
keys-in-model = On a model
keys-in-log = Logging a print
keys-in-queue = In the print queue
keys-search = Search
keys-move = Move between models
keys-open = Open the model
keys-select-all = Select all
keys-rename = Rename
keys-trash = Move to trash
keys-undo = Undo the last file action
keys-queue = Add to the queue
keys-queue-options = Add with options
keys-favourite = Favourite
keys-log = Log a print
keys-open-file = Open the file
keys-tag = Add a tag
keys-notes = Write a note
keys-outcome = Success, partial, failed
keys-save = Save
keys-reorder = Move a print up or down
keys-back = Back
keys-tab = Next control
keys-settings = Settings
keys-this = These keys

# Advice pane on the model page, before either has been used

advice-title = Advice
advice-suggest = Starting settings for what the recipe leaves empty.
advice-check = Overhangs, bed contact, tall thin parts and fit. Stays on this computer.

about-line = Every model you print, and how each one went.
