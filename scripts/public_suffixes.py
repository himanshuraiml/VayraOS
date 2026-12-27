#!/usr/bin/env python3
"""Makes hal/src/suffixes.txt from https://publicsuffix.org/list/public_suffix_list.dat:
scripts/public_suffixes.py public_suffix_list.dat > hal/src/suffixes.txt"""
import sys

rules = set()
for line in open(sys.argv[1], encoding="utf-8"):
    rule = line.split()[0] if line.split() else ""
    if rule and not rule.startswith("//"):
        mark = "!" if rule.startswith("!") else "*." if rule.startswith("*.") else ""
        labels = [l.encode("idna").decode() for l in rule[len(mark):].split(".")]
        rules.add(mark + ".".join(labels).lower())
sys.stdout.write("\n".join(sorted(rules)) + "\n")
