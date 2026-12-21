# File Attachments & Chunked Resumable Uploads

Supports Desktop Web IDE, Mobile PWA (iPhone Safari / 4G resilient), TUI (`/attach`), and Agent tools (`attachment_list`, `attachment_inspect`, `attachment_preview`, `attachment_extract`).

## Two Upload Paths

1. **Single-Request Base64 Upload** (existing, up to 25 MiB decoded / 36 MiB HTTP limit):
   - `POST /api/files/upload`
   - `GET /api/files/uploads`
   - `DELETE /api/files/uploads/{name}`
   - `POST /api/files/analyze`
   - `POST /api/files/learn`
2. **Streaming Chunked Resumable Upload** (Sept v1.0, up to 128 MiB total, 4 MiB chunks):
   - `POST /api/attachments/init` (`filename`, `total_size`, `total_chunks`, `mime_type`, `session_id`)
   - `PUT /api/attachments/{id}/chunk/{idx}` (raw binary chunk written directly to `.nine-agent/upload_staging/{id}/chunk_{idx:04}`)
   - `POST /api/attachments/{id}/complete` (streams chunks into `.nine-agent/uploads/`, computes streaming FIPS 180-4 SHA-256 without loading whole file into RAM, detects magic-byte signature, rejects disguised executables, deduplicates against `attachments_registry`, spawns non-blocking background analysis job)
   - `GET /api/attachments` / `GET /api/attachments/{id}` / `POST /api/attachments/{id}/cancel` / `DELETE /api/attachments/{id}`

## Security Checks

- Filename sanitization (`sanitize_filename`) stripping path separators and control chars.
- Canonical containment verification inside `.nine-agent/uploads/`.
- Magic-byte inspection (`detect_file_signature`) rejecting PE/ELF/Mach-O executables disguised with document extensions.
- SHA-256 deduplication per workspace in SQLite `attachments_registry` (schema v4).
