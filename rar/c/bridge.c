/* Stands in for the rest of libarchive: the two readers for `.rar` get their input from
   Rust and leave their results where `src/lib.rs` picks them up. */
#include "archive_platform.h"
#include "archive.h"
#include "archive_entry.h"
#include "archive_entry_locale.h"
#include "archive_entry_private.h"
#include "archive_private.h"
#include "archive_read_private.h"
#include "archive_string.h"
#include "archive_time_private.h"

/* Puts up to `len` bytes from `at` on into `to`. The answer is their number, or below 0. */
extern int64_t vr_read(void *host, uint64_t at, uint8_t *to, size_t len);

/* In `rar4.c` and `rar5.c`: fails if the content of the entry that has ended is damaged. */
int vr_check_rar4(struct archive_read *a);
int vr_check_rar5(struct archive_read *a);

#define PIECE (64 * 1024)
/* No reader has to see more at once: neither a header nor a block is so large. */
#define MAX_AHEAD (64u * 1024 * 1024)

/* Kinds of text for names, see `Name` in Rust. */
struct archive_string_conv { int kind; const char *name; };
static struct archive_string_conv utf8 = {1, "UTF-8"}, utf16 = {2, "UTF-16BE"};

struct rar {
    struct archive_read a;
    struct archive_read_filter from;
    struct archive_entry entry;
    int kind;
    void *host;
    uint64_t size;
    /* `buffer[start..end]` is what comes next. */
    uint8_t *buffer;
    size_t start, end, room;
};

/* Messages. */

void archive_set_error(struct archive *a, int number, const char *f, ...) {
    char text[256];
    va_list args;
    va_start(args, f);
    vsnprintf(text, sizeof text, f, args);
    va_end(args);
    a->archive_error_number = number;
    a->error_string.length = 0;
    archive_array_append(&a->error_string, text, strlen(text));
    a->error = a->error_string.s;
}

void archive_clear_error(struct archive *a) { a->archive_error_number = 0; a->error = 0; }
int __archive_check_magic(struct archive *a, unsigned magic, unsigned state, const char *f) { return ARCHIVE_OK; }
void __archive_errx(int value, const char *text) { abort(); }
void __archive_reset_read_data(struct archive *a) {}

/* Text. */

struct archive_string *archive_array_append(struct archive_string *s, const char *p, size_t n) {
    if (n > SIZE_MAX / 4) abort();
    if (s->length + n + 1 > s->buffer_length) {
        size_t room = (s->length + n + 1) * 2;
        char *new = realloc(s->s, room);
        if (!new) abort();
        s->s = new;
        s->buffer_length = room;
    }
    memcpy(s->s + s->length, p, n);
    s->length += n;
    s->s[s->length] = 0;
    return s;
}

struct archive_string *archive_strcat(struct archive_string *s, const void *p) {
    return archive_array_append(s, p, strlen(p));
}

struct archive_string *archive_strappend_char(struct archive_string *s, char c) {
    return archive_array_append(s, &c, 1);
}

void archive_string_sprintf(struct archive_string *s, const char *f, ...) {
    char text[256];
    va_list args;
    va_start(args, f);
    vsnprintf(text, sizeof text, f, args);
    va_end(args);
    archive_strcat(s, text);
}

void archive_string_free(struct archive_string *s) {
    free(s->s);
    archive_string_init(s);
}

struct archive_string_conv *archive_string_conversion_from_charset(struct archive *a, const char *name, int best) {
    if (!strcmp(name, "UTF-8")) return &utf8;
    if (!strcmp(name, "UTF-16BE")) return &utf16;
    archive_set_error(a, -1, "unknown kind of text");
    return 0;
}

struct archive_string_conv *archive_string_default_conversion_for_read(struct archive *a) { return 0; }
const char *archive_string_conversion_charset_name(struct archive_string_conv *c) { return c ? c->name : "old"; }

/* The entry. Only what Rust asks for is kept. Of all the entries that the readers fill in,
   `kind` is known only for the one in `struct rar`; the others are thrown away. */

static struct rar *of_entry(struct archive_entry *e) { return (struct rar *)e->archive; }

struct archive_entry *archive_entry_new(void) { return calloc(1, sizeof(struct archive_entry)); }

struct archive_entry *archive_entry_clear(struct archive_entry *e) {
    struct archive *of = e->archive;
    archive_string_free(&e->ae_pathname.aes_utf8);
    archive_string_free(&e->ae_linkname.aes_utf8);
    memset(e, 0, sizeof *e);
    e->archive = of;
    return e;
}

void archive_entry_free(struct archive_entry *e) {
    if (e) { archive_entry_clear(e); free(e); }
}

static void set_text(struct archive_string *to, const char *p, size_t n) {
    to->length = 0;
    archive_array_append(to, p, n);
}

static void set_name(struct archive_entry *e, const char *p, size_t n, int kind) {
    set_text(&e->ae_pathname.aes_utf8, p, n);
    if (e->archive) of_entry(e)->kind = kind;
}

int archive_entry_copy_pathname_l(struct archive_entry *e, const char *p, size_t n, struct archive_string_conv *c) {
    set_name(e, p, n, c ? c->kind : 0);
    return 0;
}

int archive_entry_update_pathname_utf8(struct archive_entry *e, const char *p) {
    set_name(e, p, strlen(p), utf8.kind);
    return 1;
}

const char *archive_entry_pathname_utf8(struct archive_entry *e) { return e->ae_pathname.aes_utf8.s; }

static void set_link(struct archive_entry *e) { e->ae_set |= AE_SET_SYMLINK; }
int archive_entry_copy_symlink_l(struct archive_entry *e, const char *p, size_t n, struct archive_string_conv *c) { set_link(e); return 0; }
int archive_entry_update_symlink_utf8(struct archive_entry *e, const char *p) { set_link(e); return 1; }
int archive_entry_update_hardlink_utf8(struct archive_entry *e, const char *p) { set_link(e); return 1; }
void archive_entry_set_symlink_type(struct archive_entry *e, int type) {}

void archive_entry_set_size(struct archive_entry *e, la_int64_t size) {
    e->ae_stat.aest_size = size;
    e->ae_set |= AE_SET_SIZE;
}

void archive_entry_unset_size(struct archive_entry *e) { e->ae_stat.aest_size = 0; e->ae_set &= ~AE_SET_SIZE; }
void archive_entry_set_mode(struct archive_entry *e, __LA_MODE_T mode) { e->ae_stat.aest_nlink = mode; }
void archive_entry_set_filetype(struct archive_entry *e, unsigned type) {
    e->ae_stat.aest_nlink = (e->ae_stat.aest_nlink & ~AE_IFMT) | (type & AE_IFMT);
}
void archive_entry_set_is_data_encrypted(struct archive_entry *e, char is) { if (is) e->encryption |= AE_ENCRYPTION_DATA; }
void archive_entry_set_is_metadata_encrypted(struct archive_entry *e, char is) { if (is) e->encryption |= AE_ENCRYPTION_METADATA; }

void archive_entry_set_mtime(struct archive_entry *e, time_t t, long n) {}
void archive_entry_set_ctime(struct archive_entry *e, time_t t, long n) {}
void archive_entry_set_atime(struct archive_entry *e, time_t t, long n) {}
void archive_entry_set_uid(struct archive_entry *e, la_int64_t id) {}
void archive_entry_set_gid(struct archive_entry *e, la_int64_t id) {}
void archive_entry_set_uname(struct archive_entry *e, const char *name) {}
void archive_entry_set_gname(struct archive_entry *e, const char *name) {}
const char *archive_entry_copy_fflags_text(struct archive_entry *e, const char *text) { return 0; }
void __archive_ntfs_to_unix(uint64_t time, int64_t *seconds, uint32_t *rest) { *seconds = 0; *rest = 0; }

/* Input. */

const void *__archive_read_ahead(struct archive_read *a, size_t min, ssize_t *avail) {
    struct rar *r = (struct rar *)a;
    if (min == 0) min = 1;
    if (r->from.fatal) goto fatal;
    if (r->end - r->start < min) {
        uint64_t left = r->size - r->from.position;
        if (min > left) {
            if (avail) *avail = (ssize_t)(left < MAX_AHEAD ? left : MAX_AHEAD);
            return 0;
        }
        if (min > MAX_AHEAD) {
            archive_set_error(&a->archive, ENOMEM, "a part of it is too large");
            goto fatal;
        }
        size_t have = r->end - r->start;
        size_t want = min < PIECE ? PIECE : min;
        if (want > left) want = (size_t)left;
        if (want > r->room) {
            uint8_t *new = malloc(want);
            if (!new) {
                archive_set_error(&a->archive, ENOMEM, "there is not enough memory");
                goto fatal;
            }
            if (have) memcpy(new, r->buffer + r->start, have);
            free(r->buffer);
            r->buffer = new;
            r->room = want;
        } else if (have) memmove(r->buffer, r->buffer + r->start, have);
        r->start = 0;
        r->end = have;
        while (r->end < min) {
            int64_t n = vr_read(r->host, r->from.position + r->end, r->buffer + r->end, want - r->end);
            if (n <= 0 || (uint64_t)n > want - r->end) {
                archive_set_error(&a->archive, -1, "it cannot be read");
                goto fatal;
            }
            r->end += (size_t)n;
        }
    }
    if (avail) *avail = (ssize_t)(r->end - r->start);
    return r->buffer + r->start;
fatal:
    r->from.fatal = 1;
    if (avail) *avail = ARCHIVE_FATAL;
    return 0;
}

int64_t __archive_read_consume(struct archive_read *a, int64_t n) {
    struct rar *r = (struct rar *)a;
    if (n < 0) return ARCHIVE_FATAL;
    if ((uint64_t)n > r->size - r->from.position) {
        archive_set_error(&a->archive, -1, "its end is missing");
        r->from.position = r->size;
        r->start = r->end = 0;
        return ARCHIVE_FATAL;
    }
    size_t have = r->end - r->start;
    if ((uint64_t)n < have) r->start += (size_t)n;
    else r->start = r->end = 0;
    r->from.position += n;
    return n;
}

/* Only for jumping about inside of an entry, which is never asked for. */
int64_t __archive_read_seek(struct archive_read *a, int64_t offset, int whence) { return ARCHIVE_FAILED; }

int __archive_read_register_format(struct archive_read *a, void *data, const char *name,
        int (*bid)(struct archive_read *, int),
        int (*options)(struct archive_read *, const char *, const char *),
        int (*read_header)(struct archive_read *, struct archive_entry *),
        int (*read_data)(struct archive_read *, const void **, size_t *, int64_t *),
        int (*read_data_skip)(struct archive_read *),
        int64_t (*seek_data)(struct archive_read *, int64_t, int),
        int (*cleanup)(struct archive_read *),
        int (*capabilities)(struct archive_read *),
        int (*encrypted)(struct archive_read *)) {
    for (int i = 0; i < 2; i++) {
        struct archive_format_descriptor *f = &a->formats[i];
        if (f->bid) continue;
        f->data = data;
        f->name = name;
        f->bid = bid;
        f->read_header = read_header;
        f->read_data = read_data;
        f->read_data_skip = read_data_skip;
        f->cleanup = cleanup;
        return ARCHIVE_OK;
    }
    return ARCHIVE_FATAL;
}

/* For Rust. */

void vr_close(struct rar *r) {
    for (int i = 0; i < 2; i++) {
        r->a.format = &r->a.formats[i];
        if (r->a.format->cleanup) r->a.format->cleanup(&r->a);
    }
    archive_entry_clear(&r->entry);
    archive_string_free(&r->a.archive.error_string);
    free(r->buffer);
    free(r);
}

/* Null if it is no such archive, or if there is no memory. */
struct rar *vr_open(void *host, uint64_t size) {
    struct rar *r = calloc(1, sizeof *r);
    if (!r) return 0;
    r->host = host;
    r->size = size > INT64_MAX ? INT64_MAX : size;
    r->a.archive.magic = ARCHIVE_READ_MAGIC;
    r->a.archive.state = ARCHIVE_STATE_NEW;
    r->a.filter = &r->from;
    r->from.archive = &r->a;
    r->entry.archive = &r->a.archive;
    r->a.entry = &r->entry;
    archive_read_support_format_rar(&r->a.archive);
    archive_read_support_format_rar5(&r->a.archive);
    struct archive_format_descriptor *best = 0;
    int most = 0;
    for (int i = 0; i < 2; i++) {
        r->a.format = &r->a.formats[i];
        int bid = r->a.format->bid ? r->a.format->bid(&r->a, most) : 0;
        if (bid > most) { most = bid; best = r->a.format; }
    }
    if (!best) { vr_close(r); return 0; }
    r->a.format = best;
    r->a.archive.state = ARCHIVE_STATE_HEADER;
    return r;
}

struct found {
    const char *name;
    size_t name_len;
    uint64_t size;
    int32_t kind;
    uint8_t has_size, is_folder, is_special, is_secret;
};

/* 1: `found` tells of the next entry, 0: there is none, below 0: see `vr_error`. */
int vr_next(struct rar *r, struct found *found) {
    archive_clear_error(&r->a.archive);
    if (r->a.archive.state == ARCHIVE_STATE_DATA) {
        int e = r->a.format->read_data_skip(&r->a);
        if (e == ARCHIVE_EOF) archive_set_error(&r->a.archive, -1, "its end is missing");
        if (e == ARCHIVE_EOF || e < ARCHIVE_WARN) return -1;
    }
    archive_entry_clear(&r->entry);
    r->kind = 0;
    r->a.header_position = r->from.position;
    archive_clear_error(&r->a.archive);
    int e = r->a.format->read_header(&r->a, &r->entry);
    /* The first file of the next part can come right after the end of this one. */
    const void *next;
    while (e == ARCHIVE_EOF && !r->entry.encryption && r->from.position > r->a.header_position
            && (next = __archive_read_ahead(&r->a, 7, 0)) && !memcmp(next, "Rar!\x1a\x07", 6)) {
        r->a.header_position = r->from.position;
        archive_clear_error(&r->a.archive);
        e = r->a.format->read_header(&r->a, &r->entry);
    }
    struct archive_entry *a = &r->entry;
    found->is_secret = a->encryption != 0;
    if (e == ARCHIVE_EOF) return 0;
    if (e < ARCHIVE_WARN) return -1;
    r->a.archive.state = ARCHIVE_STATE_DATA;
    found->name = a->ae_pathname.aes_utf8.s;
    found->name_len = a->ae_pathname.aes_utf8.length;
    found->kind = r->kind;
    found->size = a->ae_stat.aest_size;
    found->has_size = !!(a->ae_set & AE_SET_SIZE);
    unsigned type = a->ae_stat.aest_nlink & AE_IFMT;
    found->is_folder = type == AE_IFDIR;
    found->is_special = (a->ae_set & AE_SET_SYMLINK) || (type && type != AE_IFDIR && type != AE_IFREG);
    return 1;
}

/* 1: a part of the content, that is right until the next call; 0: the end, below 0: see `vr_error`. */
int vr_data(struct rar *r, const uint8_t **part, size_t *len, int64_t *at) {
    const void *p = 0;
    *len = 0;
    archive_clear_error(&r->a.archive);
    int e = r->a.format->read_data(&r->a, &p, len, at);
    *part = p;
    if (e == ARCHIVE_EOF) {
        /* The readers are in the order of `vr_open`. */
        int fine = r->a.format == &r->a.formats[0] ? vr_check_rar4(&r->a) : vr_check_rar5(&r->a);
        return fine == ARCHIVE_OK ? 0 : -1;
    }
    return e < ARCHIVE_WARN ? -1 : 1;
}

const char *vr_error(struct rar *r, size_t *len) {
    const char *text = r->a.archive.error;
    *len = text ? strlen(text) : 0;
    return text;
}
