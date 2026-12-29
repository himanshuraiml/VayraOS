"""Copies what the decoders for VP8 and VP9 need out of libvpx into `video/libvpx`, and writes the headers that
its own build would make into `video/c/vpx`. Usage: python3 scripts/vpx_headers.py FOLDER_OF_LIBVPX

Nothing of libvpx is run: its lists are only read."""
import os
import re
import shutil
import sys

NEON = "HAVE_NEON"
ON = {"CONFIG_VP8", "CONFIG_VP8_DECODER", "CONFIG_VP9", "CONFIG_VP9_DECODER", "CONFIG_DECODERS", "CONFIG_GCC", "CONFIG_SIZE_LIMIT", NEON}
OUT = "video/c/vpx"
HEAD = "/* Made by `scripts/vpx_headers.py`. */\n#pragma once\n"


def is_true(condition):
    def value(m):
        return str((m[1] in ON) == (m[2] == "eq"))

    condition = re.sub(r'vpx_config\("(\w+)"\)\s*(eq|ne)\s*"yes"', value, condition)
    condition = re.sub(r'\$opts\{arch\}\s*eq\s*"\w+"', "False", condition)
    condition = condition.replace("&&", " and ").replace("||", " or ")
    if not re.fullmatch(r"(True|False|and|or|[\s()])*", condition):
        raise ValueError(condition)
    return eval(condition, {"__builtins__": {}})


def functions(text):
    """Of each function in a list: its type, arguments and whether there is a version for ARM."""
    text = re.sub(r"^sub .*?^}", "", text, flags=re.M | re.S)
    text = re.sub(r"^\s*#.*$", "", text, flags=re.M)
    found, other, stack = {}, {}, []
    token = re.compile(r'''(?:\}\s*(elsif|else)\s*(?:\((.*?)\)\s*)?\{)|(?:\bif\s*\((.*?)\)\s*\{)|(\})|add_proto\s+qw/([^/]*)/\s*,\s*"([^"]*)"|'''
                       r'''specialize\s+qw/([^/]*)/|\$(\w+_(?:neon|c))\s*=\s*[\'"]?(\w+)''', re.S)
    for m in token.finditer(text):
        if m[1]:
            was, _ = stack.pop()
            now = not was and (m[1] == "else" or is_true(m[2]))
            stack.append((was or now, now))
        elif m[3]:
            now = is_true(m[3])
            stack.append((now, now))
        elif m[4]:
            if stack:
                stack.pop()
        elif not all(now for _, now in stack):
            continue
        elif m[5]:
            *kind, name = m[5].split()
            found[name] = [" ".join(kind), m[6], False]
        elif m[7]:
            name, *kinds = m[7].split()
            found[name][2] |= "neon" in kinds
        elif m[8]:
            other[m[8]] = m[9]
    return found, other


def rtcd(source, name, before):
    found, other = functions(open(source).read())
    out = HEAD + before + "\n"
    for name_of, (kind, args, has_neon) in found.items():
        plain = other.get(name_of + "_c", name_of + "_c")
        out += f"{kind} {plain}({args});\n"
        if has_neon:
            fast = other.get(name_of + "_neon", name_of + "_neon")
            out += f"#if {NEON}\n{kind} {fast}({args});\n#define {name_of} {fast}\n#else\n#define {name_of} {plain}\n#endif\n"
        else:
            out += f"#define {name_of} {plain}\n"
    out += f"static inline void {name}(void) {{}}\n"
    open(f"{OUT}/{name}.h", "w").write(out)


def config(root):
    """Everything that is asked for anywhere is off, except what is needed."""
    names = set()
    for folder, _, files in os.walk(root):
        if any(part in folder for part in ("/test", "/third_party", "/build", "/examples", "/tools")):
            continue
        for f in files:
            if f.endswith((".c", ".h", ".pl")):
                names |= set(re.findall(r"\b(?:CONFIG|HAVE|VPX_ARCH)_[A-Z0-9_]+\b", open(f"{folder}/{f}", errors="replace").read()))
    out = HEAD
    for name in sorted(names - {NEON, "VPX_ARCH_ARM", "VPX_ARCH_AARCH64"}):
        out += f"#define {name} {int(name in ON)}\n"
    out += f"#ifdef __aarch64__\n#define {NEON} 1\n#define VPX_ARCH_ARM 1\n#define VPX_ARCH_AARCH64 1\n"
    out += f"#else\n#define {NEON} 0\n#define VPX_ARCH_ARM 0\n#define VPX_ARCH_AARCH64 0\n#endif\n"
    out += "#define INLINE inline\n#define RESTRICT __restrict__\n#define DECODE_WIDTH_LIMIT 4096\n#define DECODE_HEIGHT_LIMIT 4096\n"
    open(f"{OUT}/vpx_config.h", "w").write(out)


def sources(root):
    """The files that are compiled, from the lists of libvpx, and those only for ARM."""
    both, arm = [], []
    skipped = ("vpx_encoder.c", "vpx_write_yuv_frame.c", "cpudetect.c", "skin_detection.c", "rtcd.c")
    for folder, lists in {"vp8": ["vp8_common.mk", "vp8dx.mk"], "vp9": ["vp9_common.mk", "vp9dx.mk"], "vpx_dsp": ["vpx_dsp.mk"],
                          "vpx": ["vpx_codec.mk"], "vpx_mem": ["vpx_mem.mk"], "vpx_scale": ["vpx_scale.mk"], "vpx_util": ["vpx_util.mk"]}.items():
        for name in lists:
            stack = []
            for line in open(f"{root}/{folder}/{name}"):
                line = line.split("#")[0].strip()
                if m := re.match(r"if(n?)eq \((.*),(\w*)\)", line):
                    what = m[2]
                    if what.startswith("$(filter yes,"):
                        now = any(n in ON for n in re.findall(r"\$\((\w+)\)", what)) != (m[3] == "") if not m[1] else any(n in ON for n in re.findall(r"\$\((\w+)\)", what))
                    else:
                        now = all(n in ON for n in re.findall(r"\$\((\w+)\)", what)) != bool(m[1])
                    stack.append(now)
                elif line == "else":
                    stack[-1] = not stack[-1]
                elif line == "endif":
                    stack.pop()
                elif all(stack) and (m := re.match(r"\w+_SRCS-(yes|\$\((\w+)\))\s*\+=\s*(\S+\.c)$", line)):
                    if m[1] != "yes" and m[2] not in ON or line.endswith(skipped):
                        continue
                    # Without the version for ARM, everything still has to be complete.
                    (arm if m[2] == NEON or "/neon/" in m[3] or m[3].startswith("arm/") else both).append(f"{folder}/{m[3]}")
    return both, arm


def main():
    root = sys.argv[1]
    os.makedirs(OUT, exist_ok=True)
    config(root)
    types = "#include \"vpx/vpx_integer.h\"\n"
    dsp = "#include \"vpx_dsp/vpx_dsp_common.h\"\n#include \"vpx_dsp/vpx_filter.h\"\n"
    vp8 = "struct blockd; struct macroblockd; struct loop_filter_info; struct block; struct macroblock; struct variance_vtable; union int_mv; struct yv12_buffer_config;\n"
    vp9 = ("#include \"vp9/common/vp9_common.h\"\n#include \"vp9/common/vp9_enums.h\"\n#include \"vp9/common/vp9_filter.h\"\n"
           "struct macroblockd; struct macroblock; struct vp9_sad_table; struct search_site_config; struct mv; union int_mv; struct yv12_buffer_config;\n")
    rtcd(f"{root}/vp8/common/rtcd_defs.pl", "vp8_rtcd", types + vp8)
    rtcd(f"{root}/vp9/common/vp9_rtcd_defs.pl", "vp9_rtcd", types + vp9)
    rtcd(f"{root}/vpx_dsp/vpx_dsp_rtcd_defs.pl", "vpx_dsp_rtcd", types + dsp)
    rtcd(f"{root}/vpx_scale/vpx_scale_rtcd.pl", "vpx_scale_rtcd", types + "struct yv12_buffer_config;\n")
    open(f"{OUT}/vpx_version.h", "w").write(HEAD + '#define VERSION_MAJOR 1\n#define VERSION_MINOR 17\n#define VERSION_PATCH 0\n'
                                           '#define VERSION_EXTRA ""\n#define VERSION_PACKED 0x011100\n#define VERSION_STRING_NOSP "v1.17.0"\n')
    both, arm = sources(root)
    wanted = ["LICENSE", "PATENTS", "AUTHORS"] + both + arm + ["vpx/vp8dx.h", "vpx/vpx_decoder.h"]
    seen = set(wanted)
    while wanted:
        path = wanted.pop()
        text = open(f"{root}/{path}", errors="replace").read()
        for name in re.findall(r'^\s*#\s*include\s+"([^"]+)"', text, re.M):
            for place in (os.path.normpath(f"{os.path.dirname(path)}/{name}"), name):
                if place not in seen and os.path.exists(f"{root}/{place}"):
                    seen.add(place)
                    wanted.append(place)
        os.makedirs(os.path.dirname(f"video/libvpx/{path}") or ".", exist_ok=True)
        shutil.copyfile(f"{root}/{path}", f"video/libvpx/{path}")
    for name, files in ("sources", both), ("sources-arm", arm):
        open(f"{OUT}/{name}.txt", "w").write("".join(f + "\n" for f in sorted(files)))


if __name__ == "__main__":
    main()
