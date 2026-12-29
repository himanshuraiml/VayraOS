/* The reader for old archives, unchanged, and what it forgets: at the end of a file that was only
   stored it does not come to where it would compare the checksum. */
#include "archive_read_support_format_rar.c"

int vr_check_rar4(struct archive_read *a) {
    struct rar *rar = a->format->data;
    if (rar->entry_eof || rar->file_crc == rar->crc_calculated) return ARCHIVE_OK;
    archive_set_error(&a->archive, ARCHIVE_ERRNO_FILE_FORMAT, "File CRC error");
    return ARCHIVE_FAILED;
}
