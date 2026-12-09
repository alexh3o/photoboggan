# 📋 Todo List & Ideas - Photoboggan

## 🚀 Next in line / Done

- [x] *feat* `faces`: re-render faces under a user set dimensions in faces review (RAM only, no disk writes)
- [x] *feat* `metadata`: option to **write metadata in xmp sidecars** instead of embedded
- [x] *feat* `metadata`: option to choose xmp sidecar naming between photo.xmp and photo.ext.xmp
- [x] *refactor* `metadata`: sharing the same xmp for two files with same name different extension is now allowed
- [x] *feat* `metadata`: **exif time shift** (to fix bad camera settings afterwards)
- [x] *fix* `metadata`: xmp sidecars are not synced as image embedded metadata when modified
- [x] *feat* `search`: search in titles and descriptions with search box
- [x] *refactor* `wizard`: add xmp sidecar choice to xmp wizard
- [x] *fix* `context_menu`: key I is still mentioned as exif sheet shortcut
- [x] *feat* `metadata`: add **focal length metadata edition**
- [x] *feat* `metadata`: add **camera metadata edition**
- [x] *feat* `UI`: make filename and file dimensions clickable in info panel to launch rename and resize functions
- [x] *refactor* `UI`: make info panel fields and their value hold on one line when possible
- [x] *feat* `metadata`: **lens metadata writing** (for manual / old lenses) with autocompletion
- [x] *feat* `UI`: specific info panel display when multiple photos are selected

## 💡 Ideas / Longer term / On hold / Secondary

- [ ] *feat* `scripts`: **user scripts/recipes** (launch integration with selected scans and actions, ex: integrity + thumbs + faces + phash + content analysis)
- [ ] *chore* `semantic`: add content search score setting filter to recipes
- [ ] *feat* `grid`:improve chronological view

## ⚖️ Undecided

- [ ] *feat* `files`: optionnally prevent deletion of photos with stars
- [ ] *refactor* `semantic`: allow larger scores
- [ ] *feat* `collection`: database data dashboard (hash, phash, face scanned, content analyzed, thumbnails)
- [ ] *feat* `files`: show additional filetypes (whitelist) that are opened with default OS app
- [ ] *feat* `applications`: handle open with programs for selections with multiple photos (scripts...)
- [ ] *feat* `files`: unrecognized filetypes (ex: unsupported raw) should be opened by OS

## ❄️ Cold storage

- [ ] *feat* `metadata`: international title and description
- [ ] *feat* `faces`: selectively create a face thumbnail (for low resolution faces, with min resolution setting)
- [ ] *feat* `formats`: live photos
- [ ] *fix*  `maps`: imported mbtiles are shaped as rectangles, multizones and shapes are not respected => precision improved but not 100% fixed,  do not use as private meanwhile
- [ ] *feat* `duplicates`: manage duplicates folder actions like in dupeguru => a bit off core and complex
- [ ] *perf* `safety`: improve integrity check - currently gets 10/11 corrupted sample set => solution known but with maintenance impact
- [ ] *feat* `people`: return button when going into someone's photos from its badge => people button does it
- [ ] *feat* `thumbnails`: option to keep loading folder thumbnails out of sight
- [ ] *fix* `tree`: reordering root folders with grips in settings sometimes leaves them pending and needing a click confirmation => that's when dropping with the mouse pointer out of the reorder drag n drop zone
- [ ] *fix* `keywords`: fail to write keyword => to be reproduced
- [ ] *feat* `files`: say which program locks the file when metadata write is blocked => only if it happens often (ex: microsoft onedrive sync service)
- [ ] *feat* `grid`: option to hide RAW by default => privacy sets can be used
- [ ] *feat* `duplicates`: prefilter duplicates search targets to reduce scan/ search time => participates in never having a fast experience when all is scanned

## ❌ Ruled out

- [ ] *feat* `faces`: **better resolution for faces** view thumbnails : can be demanding on storage with big collections, goes against staying light principle
- [ ] *feat* `editing`: **Image editing**, cropping : not a goal of the app
- [ ] *fix* `dev`: vulnerability npm audit detected by claude: dev problem only
- [ ] *feat* `maps`: add world map download with user chosen level, host on github: lower levels are already taken with mbtiles, so it's less useful
- [ ] *feat* `faces`: resize / move face area => just delete and add again
- [ ] *feat* `Controls`: **keyboard shortcuts** and **mouse controls** customizing: adds code & user support complexity
- [ ] *feat* `Controls`: Add **mouse settings** screen

---

# Tests & Notes

## 🧪 To be tested & potential bugs to be confirmed

- [ ] `linux` Test Linux Release
- [ ] `backup` restoring data from data folder
