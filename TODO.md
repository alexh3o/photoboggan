# 📋 Todo List & Ideas - Photoboggan

## 🚀 Next in line / Done

- [x] *feat* `filters`: add filter to see photos without date taken metadata
- [x] *style* `filters`: same style for filters panel input zones
- [x] *style* `info_panel`: group exposure and gear
- [x] *style* `info_panel`: use more visible alignment on line returns
- [x] *feat* `info_panel`: add flash info in exposure info
- [x] *feat* `settings`: add search
- [x] *style* `settings`: restyle and make uniform
- [x] *fix* `color_picker`: add custom color picker to avoid webview2 bug leading to freezes
- [x] *style* `tooltips`: kdb style key shortcuts
- [x] *refactor* `info_panel`: change click actions to match most usual actions, add context menu
- [x] *refactor* `styles`: group css elements with similar looks and functions; tokenize
- [x] *refactor* `resize`: use recentes/faves functions from import modal in resize modal
- [x] *chore* `exiftool`: ligrate to exiftool 13.68
- [x] *fix* `UI`: import thumbnails and unlink compare toggles rolled back to checkboxes
- [x] *chore* `semantic`: add content search score setting filter to development documentation recipes
- [ ] *fix* `private`: private photos should be seen by import collection check

## 💡 Ideas / Longer term / On hold / Secondary

- [ ] *feat* `scripts`: **user scripts/recipes** (launch integration with selected scans and actions, ex: integrity + thumbs + faces + phash + content analysis)
- [ ] *feat* `rename`: get date from filename
- [ ] *feat* `resize`: copy/resize to nas is refused because no trash, offer to open destination folder

## ⚖️ Undecided

- [ ] *feat* `files`: optionally prevent deletion of photos with stars
- [ ] *refactor* `semantic`: allow larger scores
- [ ] *feat* `collection`: database data dashboard (hash, phash, face scanned, content analyzed, thumbnails)
- [ ] *feat* `files`: show additional filetypes (whitelist) that are opened with default OS app
- [ ] *feat* `applications`: handle open with programs for selections with multiple photos (scripts...)
- [ ] *feat* `files`: unrecognized filetypes (ex: unsupported raw) should be opened by OS

## ❄️ Cold storage

- [ ] *feat* `metadata`: international title and description
- [ ] *feat* `formats`: live photos
- [ ] *fix*  `maps`: imported mbtiles are shaped as rectangles, multizones and shapes are not respected => precision improved but not 100% fixed,  do not use as private meanwhile
- [ ] *feat* `duplicates`: manage duplicates folder actions like in dupeguru => a bit off core and complex
- [ ] *perf* `safety`: improve integrity check - currently gets 10/11 corrupted sample set => solution known but with maintenance impact
- [ ] *feat* `people`: return button when going into someone's photos from its badge => people button does it
- [ ] *feat* `thumbnails`: option to keep loading folder thumbnails out of sight
- [ ] *fix* `tree`: reordering root folders with grips in settings sometimes leaves them pending and needing a click confirmation => that's when dropping with the mouse pointer out of the reorder drag n drop zone
- [ ] *feat* `files`: say which program locks the file when metadata write is blocked => only if it happens often (ex: microsoft onedrive sync service)
- [ ] *feat* `grid`: option to hide RAW by default => privacy sets can be used
- [ ] *feat* `duplicates`: prefilter duplicates search targets to reduce scan/ search time => participates in never having a fast experience when all is scanned

## ❌ Ruled out

- [ ] *feat* `faces`: **better resolution for faces** view thumbnails : can be demanding on storage with big collections, goes against staying light principle, addressed with on demand render in RAM
- [ ] *feat* `editing`: **Image editing**, cropping : not a goal of the app
- [ ] *fix* `dev`: vulnerability npm audit detected by claude: dev problem only
- [ ] *feat* `faces`: resize / move face area => just delete and add again
- [ ] *feat* `Controls`: **keyboard shortcuts** and **mouse controls** customizing: adds code & user support complexity

---

# Tests & Notes

## 🧪 To be tested & potential bugs to be confirmed

- [ ] `linux` Test Linux Release
- [ ] `backup` restoring data from data folder
