/* Between the engine and Rust. Only text goes through here, in both directions, so that
   Rust never has to keep track of the engine's objects. */
#include <stdlib.h>
#include <string.h>
#include "quickjs.h"

/* In Rust; see `src/engine.rs` for what they mean. */
extern void *vs_alloc(size_t size);
extern void vs_dealloc(void *p, size_t size);
extern int vs_random(void *host, uint8_t *to, size_t len);
extern int64_t vs_clock(void *host, int real);
extern int vs_zone(void *host, int64_t ms);
extern int vs_is_late(void *host);
/* The answer has to be given back with `vs_dealloc`; null for none. */
extern char *vs_ask(void *host, int what, const char *text, size_t len, size_t *answer_len);
extern void vs_error(void *host, const char *text, size_t len);

typedef struct {
    JSRuntime *runtime;
    JSContext *context;
    void *host;
    JSValue handler;
    size_t limit;
    /* When to look for garbage, if it was set here. */
    size_t next;
} Engine;

/* Memory: the size is kept in front of each block. */

#define HEAD 16

static size_t js_size(const void *p) { return p ? *(const size_t *)((const char *)p - HEAD) : 0; }

static void *js_get(void *o, size_t size) {
    if (!size || size > SIZE_MAX / 2) return NULL;
    char *p = vs_alloc(size + HEAD);
    if (!p) return NULL;
    *(size_t *)p = size;
    return p + HEAD;
}

static void *js_get_zeros(void *o, size_t count, size_t size) {
    if (size && count > SIZE_MAX / size) return NULL;
    void *p = js_get(o, count * size);
    if (p) memset(p, 0, count * size);
    return p;
}

static void js_give(void *o, void *p) {
    if (p) vs_dealloc((char *)p - HEAD, js_size(p) + HEAD);
}

static void *js_resize(void *o, void *p, size_t size) {
    if (!p) return js_get(o, size);
    if (!size) { js_give(o, p); return NULL; }
    size_t old = js_size(p);
    /* Making it a little smaller is not worth a copy. */
    if (size <= old && size >= old / 2) return p;
    void *new = js_get(o, size);
    if (!new) return size < old ? p : NULL;
    memcpy(new, p, old < size ? old : size);
    js_give(o, p);
    return new;
}

static const JSMallocFunctions memory = {js_get_zeros, js_get, js_give, js_resize, js_size};

static int random_bytes(void *host, uint8_t *to, size_t len) { return vs_random(host, to, len); }
static int64_t real_clock(void *host) { return vs_clock(host, 1); }
static int64_t steady_clock(void *host) { return vs_clock(host, 0); }
static int is_late(JSContext *c, void *host) { return vs_is_late(host); }

/* Tells Rust about an exception, with where it happened. */
static void report(JSContext *c) {
    Engine *e = JS_GetContextOpaque(c);
    JSValue error = JS_GetException(c);
    size_t len;
    const char *text = JS_ToCStringLen(c, &len, error);
    if (!text) {
        JS_FreeValue(c, JS_GetException(c));
        vs_error(e->host, "unknown error", 13);
    } else {
        JSValue stack = JS_IsError(error) ? JS_GetPropertyStr(c, error, "stack") : JS_UNDEFINED;
        const char *where = JS_IsString(stack) ? JS_ToCString(c, stack) : NULL;
        size_t more = where ? strlen(where) : 0;
        char *all = more ? js_malloc(c, len + 1 + more) : NULL;
        if (all) {
            memcpy(all, text, len);
            all[len] = '\n';
            memcpy(all + len + 1, where, more);
            vs_error(e->host, all, len + 1 + more);
            js_free(c, all);
        } else {
            vs_error(e->host, text, len);
        }
        if (where) JS_FreeCString(c, where);
        if (JS_IsException(stack)) JS_FreeValue(c, JS_GetException(c));
        JS_FreeValue(c, stack);
        JS_FreeCString(c, text);
    }
    JS_FreeValue(c, error);
}

/* The only function that scripts get from us: a number and a text in, a text or null out.
   `dom.js` keeps it for itself. */
static JSValue ask(JSContext *c, JSValueConst this, int argc, JSValueConst *argv) {
    Engine *e = JS_GetContextOpaque(c);
    int32_t what;
    size_t len, answer_len = 0;
    if (argc < 2 || JS_ToInt32(c, &what, argv[0])) return JS_EXCEPTION;
    const char *text = JS_ToCStringLen(c, &len, argv[1]);
    if (!text) return JS_EXCEPTION;
    char *answer = vs_ask(e->host, what, text, len, &answer_len);
    JS_FreeCString(c, text);
    if (!answer) return JS_NULL;
    JSValue value = JS_NewStringLen(c, answer, answer_len);
    vs_dealloc(answer, answer_len);
    return value;
}

/* What `document.all` does if it is called. Scripts must take it for `undefined`, although it is
   there: they compare with it to know whether a value is really missing. */
static JSValue nothing(JSContext *c, JSValueConst this, int argc, JSValueConst *argv) {
    return JS_NULL;
}

/* Bytes for scripts, which get a copy each time. 0: from a text with a character up to 255 for
   each, 1: to such a text, 2: from a text as UTF-8, 3: to a text from UTF-8. 4: gives back what nobody
   needs any more, such as pictures that scripts have drawn. */
static JSValue bytes(JSContext *c, JSValueConst this, int argc, JSValueConst *argv) {
    int32_t how;
    size_t len, n = 0;
    if (argc < 2 || JS_ToInt32(c, &how, argv[0])) return JS_EXCEPTION;
    JSValue value = JS_EXCEPTION;
    if (how == 4) {
        JS_RunGC(JS_GetRuntime(c));
        return JS_UNDEFINED;
    }
    if (how == 0 || how == 2) {
        const char *text = JS_ToCStringLen(c, &len, argv[1]);
        if (!text) return JS_EXCEPTION;
        uint8_t *to = how == 0 ? js_malloc(c, len + 1) : NULL;
        for (size_t i = 0; to && i < len; i++) {
            uint8_t b = text[i];
            to[n++] = b >= 0xC0 && i + 1 < len ? (b & 3) << 6 | (text[++i] & 0x3F) : b;
        }
        if (how == 2) value = JS_NewUint8ArrayCopy(c, (const uint8_t *)text, len);
        else if (to) value = JS_NewUint8ArrayCopy(c, to, n);
        js_free(c, to);
        JS_FreeCString(c, text);
        return value;
    }
    const uint8_t *from = JS_GetUint8Array(c, &len, argv[1]);
    if (!from) return JS_EXCEPTION;
    if (how == 3) return JS_NewStringLen(c, (const char *)from, len);
    char *to = len < SIZE_MAX / 2 ? js_malloc(c, 2 * len + 1) : NULL;
    if (!to) return JS_EXCEPTION;
    for (size_t i = 0; i < len; i++) {
        if (from[i] >= 0x80) {
            to[n++] = 0xC0 | from[i] >> 6;
            to[n++] = 0x80 | (from[i] & 0x3F);
        } else to[n++] = from[i];
    }
    value = JS_NewStringLen(c, to, n);
    js_free(c, to);
    return value;
}

/* A module that is ready to run. */
static JSValue compile_module(JSContext *c, const char *text, size_t len, const char *name) {
    JSValue f = JS_Eval(c, text, len, name, JS_EVAL_TYPE_MODULE | JS_EVAL_FLAG_COMPILE_ONLY);
    if (JS_IsException(f)) return f;
    JSValue meta = JS_GetImportMeta(c, JS_VALUE_GET_PTR(f));
    if (!JS_IsException(meta)) JS_SetPropertyStr(c, meta, "url", JS_NewString(c, name));
    JS_FreeValue(c, meta);
    return f;
}

/* Runs a text as a script of the page, as `eval` would but with a name for messages. */
static JSValue run(JSContext *c, JSValueConst this, int argc, JSValueConst *argv) {
    size_t len;
    if (argc < 3) return JS_EXCEPTION;
    const char *text = JS_ToCStringLen(c, &len, argv[0]);
    const char *name = text ? JS_ToCString(c, argv[1]) : NULL;
    JSValue value = JS_EXCEPTION;
    if (name && !JS_ToBool(c, argv[2])) value = JS_Eval(c, text, len, name, JS_EVAL_TYPE_GLOBAL);
    else if (name) {
        value = compile_module(c, text, len, name);
        if (!JS_IsException(value)) value = JS_EvalFunction(c, value);
    }
    if (name) JS_FreeCString(c, name);
    if (text) JS_FreeCString(c, text);
    return value;
}

enum { ASK_RESOLVE = 100, ASK_MODULE = 101 };

static char *module_name(JSContext *c, const char *base, const char *name, void *host) {
    size_t base_len = strlen(base), name_len = strlen(name), len = 0;
    char *both = js_malloc(c, base_len + 1 + name_len);
    if (!both) return NULL;
    memcpy(both, base, base_len + 1);
    memcpy(both + base_len + 1, name, name_len);
    char *full = vs_ask(host, ASK_RESOLVE, both, base_len + 1 + name_len, &len);
    js_free(c, both);
    if (!full) {
        JS_ThrowTypeError(c, "cannot find module %s", name);
        return NULL;
    }
    char *copy = js_malloc(c, len + 1);
    if (copy) {
        memcpy(copy, full, len);
        copy[len] = 0;
    }
    vs_dealloc(full, len);
    return copy;
}

static JSModuleDef *load_module(JSContext *c, const char *name, void *host) {
    size_t len = 0;
    char *text = vs_ask(host, ASK_MODULE, name, strlen(name), &len);
    if (!text) {
        JS_ThrowTypeError(c, "cannot load module %s", name);
        return NULL;
    }
    /* The engine wants a zero after the text. */
    char *copy = js_malloc(c, len + 1);
    if (copy) {
        memcpy(copy, text, len);
        copy[len] = 0;
    }
    vs_dealloc(text, len);
    if (!copy) return NULL;
    JSValue f = compile_module(c, copy, len, name);
    js_free(c, copy);
    if (JS_IsException(f)) return NULL;
    JSModuleDef *m = JS_VALUE_GET_PTR(f);
    JS_FreeValue(c, f);
    return m;
}

static void rejected(JSContext *c, JSValueConst promise, JSValueConst reason, bool handled, void *host) {
    if (handled) return;
    JS_Throw(c, JS_DupValue(c, reason));
    report(c);
}

void vs_end(Engine *e) {
    if (e->context) {
        JS_FreeValue(e->context, e->handler);
        JS_FreeContext(e->context);
    }
    if (e->runtime) JS_FreeRuntime(e->runtime);
    vs_dealloc(e, sizeof *e);
}

/* `dom` is a function of `(ask, run, bytes)`; what it returns gets the events. Null: no memory. */
Engine *vs_start(void *host, size_t memory_limit, size_t stack, const char *dom, size_t dom_len) {
    Engine *e = vs_alloc(sizeof *e);
    if (!e) return NULL;
    *e = (Engine){.host = host, .limit = memory_limit, .handler = JS_UNDEFINED};
    JSRuntimeOptions options = {
        .version = JS_RUNTIME_OPTIONS_VERSION,
        .malloc_functions = &memory,
        .random_bytes = random_bytes,
        .random_opaque = host,
        .realtime_clock = real_clock,
        .monotonic_clock = steady_clock,
        .timezone_offset = vs_zone,
        .clock_opaque = host,
    };
    e->runtime = JS_NewRuntime3(&options);
    if (!e->runtime) { vs_end(e); return NULL; }
    JS_SetMemoryLimit(e->runtime, memory_limit);
    JS_SetMaxStackSize(e->runtime, stack);
    JS_SetInterruptHandler(e->runtime, is_late, host);
    JS_SetModuleLoaderFunc(e->runtime, module_name, load_module, host);
    JS_SetHostPromiseRejectionTracker(e->runtime, rejected, host);
    JSContext *c = e->context = JS_NewContext(e->runtime);
    if (!c) { vs_end(e); return NULL; }
    JS_SetContextOpaque(c, e);
    JSValue f = JS_Eval(c, dom, dom_len, "dom.js", JS_EVAL_TYPE_GLOBAL);
    if (!JS_IsException(f)) {
        JSValue args[] = {JS_NewCFunction(c, ask, "ask", 2), JS_NewCFunction(c, run, "run", 3), JS_NewCFunction(c, bytes, "bytes", 2), JS_NewCFunction(c, nothing, "all", 0)};
        JS_SetIsHTMLDDA(c, args[3]);
        e->handler = JS_Call(c, f, JS_UNDEFINED, 4, (JSValueConst *)args);
        for (int i = 0; i < 4; i++) JS_FreeValue(c, args[i]);
        JS_FreeValue(c, f);
    }
    if (!JS_IsFunction(c, e->handler)) {
        if (JS_HasException(c)) report(c);
        vs_end(e);
        return NULL;
    }
    return e;
}

/* Waits for nothing: runs what promises have left to do. */
static void run_jobs(Engine *e) {
    JSContext *c;
    int more;
    while ((more = JS_ExecutePendingJob(e->runtime, &c)) != 0) {
        if (more < 0) report(c);
        if (vs_is_late(e->host)) break;
    }
}

/* The engine looks for garbage when it has half as much again as was left the last time. With
   much in use that is beyond the limit, and scripts would end though there is room. */
static void keep_threshold_low(Engine *e) {
    size_t next = JS_GetGCThreshold(e->runtime), high = e->limit - e->limit / 8;
    if (next > high && next != e->next) {
        size_t some = next / 3 * 2 + e->limit / 32;
        e->next = some > high ? some : high;
        JS_SetGCThreshold(e->runtime, e->next);
    }
}

/* Gives an event to `dom.js`. The answer as for `vs_ask`. */
char *vs_tell(Engine *e, int what, const char *text, size_t len, size_t *answer_len) {
    JSContext *c = e->context;
    JS_UpdateStackTop(e->runtime);
    keep_threshold_low(e);
    JSValue args[] = {JS_NewInt32(c, what), JS_NewStringLen(c, text, len)};
    JSValue result = JS_Call(c, e->handler, JS_UNDEFINED, 2, (JSValueConst *)args);
    JS_FreeValue(c, args[1]);
    if (JS_IsException(result)) report(c);
    run_jobs(e);
    char *answer = NULL;
    if (JS_IsString(result)) {
        size_t n;
        const char *s = JS_ToCStringLen(c, &n, result);
        if (s && (answer = vs_alloc(n ? n : 1))) {
            memcpy(answer, s, n);
            *answer_len = n;
        }
        if (s) JS_FreeCString(c, s);
        else JS_FreeValue(c, JS_GetException(c));
    }
    JS_FreeValue(c, result);
    return answer;
}
