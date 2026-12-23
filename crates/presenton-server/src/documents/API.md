# `crate::documents` — uploaded-document text extraction

Port of upstream `services/documents_loader.py` (+ `liteparse_service.py`,
`office_document_service.py`, `document_conversion_service.py`,
`utils/ocr_language.py`). Routes live in `src/routes/documents.rs`
(`/api/v1/ppt/files/{upload,mcp-upload,decompose,update}` and the Next
route `/api/read-file`).

## For generation / chat

```rust
use crate::documents;

// `DocumentsLoader(file_paths, presentation_language).load_documents(temp_dir)`
// followed by `.documents`: one string per path, same order.
let docs: Vec<String> =
    documents::load_documents(&state, owner, &file_paths, language.as_deref()).await?;

// Upstream joins them for the outline / generation prompt:
let additional_context = docs.join("\n\n");                 // outlines.py, presentation.py (api v1 generate)
let parts = docs.into_iter().filter(|d| !d.is_empty());     // smart generation (`source_parts`)
```

* `file_paths` are paths returned by `/files/upload`, `/files/mcp-upload` or
  `/files/decompose` (the `.txt` files). Each is resolved with
  `temp_files::resolve(.., must_exist = true)` under the owner's temp dir,
  exactly like `TEMP_FILE_SERVICE.resolve_existing_temp_paths`; a path outside
  → `ApiError` 400 "File path must stay within the temp directory", a missing
  file → 404 "File not found".
* `language` is the presentation language label (e.g. `"English"`,
  `"French (Français)"`); it only selects the OCR language
  (`documents::ocr_language::presentation_language_to_ocr_code`).
* Per extension (lower-cased), as upstream:
  * `.txt` → file read as UTF-8 (invalid UTF-8 → 500, like Python's strict read).
  * `.pdf` → text layer + OCR of image-only / image-bearing pages, laid out
    like LiteParse (spatial grid projection).
  * office (`.docx/.docm/.pptx/.pptm/.xlsx/.xlsm/.odt/.odp/.ods/.csv/.tsv`)
    → native XML extraction (identical to `office_document_service`).
    `.doc/.ppt/.xls/.rtf` → 400 "<name> is an old Word .doc file, which isn't
    supported. …".
  * images (`.jpg/.jpeg/.png/.gif/.bmp/.tif/.tiff/.webp`) → decoded natively
    exactly like upstream's Pillow step (first frame, transparency onto white,
    EXIF/TIFF orientation; pixel-identical to Pillow 13 on 64 test images),
    then OCRed at 300 dpi on the page ImageMagick's `-density 150` PDF of the
    PNG described (page `px * 72 / 150` pt per side printed with `%g`, the
    image stretched over it), built directly without a PDF or ImageMagick:
    the raster tesseract gets is byte-identical to the old path's on 70 test
    images. Undecodable images → 400 unreadable.
  * anything else → LiteParse's `convertToPdf`: office/spreadsheet extensions
    LiteParse knows (`.dotx/.ott/.pot/.rtf/.key/...`) go through LibreOffice;
    `.pdf` and extensionless files are sniffed like `file-type`; an
    extensionless image is decoded the way ImageMagick read it (no EXIF
    orientation, alpha as a soft mask, every GIF frame / TIFF page as a page,
    `image::decode_like_imagemagick`) and OCRed at the LiteParse DPI; `.svg`
    answers upstream's 500 "… Conversion failed: Ghostscript is required to
    convert SVG files but is not installed. …" (deviation
    `documents-svg-no-ghostscript`); everything else (e.g. `.md`) is read as
    UTF-8 text.
  * Every result goes through `clean_extracted_document_text` (strips a stored
    LiteParse JSON wrapper).
* Errors are `ApiError`s with upstream's status/detail (400 unreadable file,
  500 "Failed to parse document <name>: <reason>").
* The work runs on the blocking pool (`spawn_blocking`); OCR shells out to
  `tesseract` (see "Runtime dependencies").

Lower-level, synchronous pieces (no `AppState` needed):

```rust
documents::extract_text(path: &Path, ocr_language: &str) -> Result<String, DocumentError>
documents::clean_extracted_document_text(text: &str) -> String
documents::office::extract_office_document_text(path) -> Result<String, OfficeDocumentError>
documents::pdf::parse_pdf(bytes, &PdfOptions) -> Result<String, PdfError>   // LiteParse text output
```

The chat agent's per-attachment trimming (`_trim_document_text`) and
character budgets belong to the chat module; it should call
`load_documents` with a single path per attachment, as upstream does.

## Runtime dependencies

* OCR: the `tesseract` executable (5.x) and `<lang>.traineddata`
  (`TESSDATA_PREFIX` / `LITEPARSE_TESSDATA_PATH`, default
  `/usr/share/tesseract-ocr/5/tessdata`), run with `--oem 1 --psm 6` and
  `OMP_THREAD_LIMIT=1` (OpenMP makes small pages ~50x slower). Replaces tesseract.js (WASM) +
  Node + pdfium + sharp + ImageMagick. Without it, OCR pages contribute no text.
* Optional, the one external program LiteParse runs that is kept, found and
  invoked the same way (`convert.rs`): LibreOffice (`libreoffice`, else
  `soffice`, else the macOS/Windows install paths): `--headless --invisible
  --convert-to pdf --outdir <tmp> <file>`, 120 s. Only for office formats
  upstream does not extract natively (`.dotx`, `.ott`, `.pot`, `.rtf` under
  another name, ...); without it, 500 "… Conversion failed: LibreOffice is
  not installed. …". Its temporary files go to `LITEPARSE_TMPDIR` or the OS
  temp dir (`liteparse-XXXXXX`, removed afterwards).
* ImageMagick and Ghostscript are not used (no `magick`/`convert`/`gs` is
  ever spawned).
* Everything else (PDF parsing, fonts incl. the Adobe CJK CMaps, rendering
  for OCR, image decoding and the former ImageMagick image-to-PDF step,
  native office formats) is pure Rust.
