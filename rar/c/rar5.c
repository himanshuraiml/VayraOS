/* The reader for new archives, unchanged, and what it forgets: it never compares the checksum
   of files that were only stored. */
#include "archive_read_support_format_rar5.c"

int vr_check_rar5(struct archive_read *a) {
    struct rar5 *rar5 = a->format->data;
    if (rar5->file.eof || rar5->file.dir) return ARCHIVE_OK;
    rar5->file.eof = 1;
    return verify_checksums(a);
}
