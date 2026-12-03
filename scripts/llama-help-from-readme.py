#!/usr/bin/env python3
"""Rebuild `llama-server --help` from llama.cpp's tools/server/README.md.

llama-gen-docs writes the server's options into that README as tables, from
the same option list `--help` prints. This undoes its markdown escaping and
lays each option out the way common_arg::to_string() does (40-column flag
field, help wrapped at 70), in common_params_print_usage()'s section order.
arg.cpp names the speculative options (`.set_spec()`), which the README
folds into the other tables.

    llama-help-from-readme.py README.md arg.cpp > llama_server_help_bNNNNN.txt
"""
import re
import sys

LEAD = 40
WIDTH = 70


def spec_firsts(arg_cpp):
    """The first name of every option arg.cpp marks `.set_spec()`."""
    out = set()
    for m in re.finditer(r"\.set_spec\(\)", arg_cpp):
        start = arg_cpp.rfind("add_opt(common_arg(", 0, m.start())
        names = re.search(r"\{\s*(\"[^}]*)\}", arg_cpp[start:m.start()])
        if names:
            out.add(re.findall(r'"([^"]+)"', names.group(1))[0])
    return out


def rows(readme):
    """(section, args, hint, help) for every option row, in order."""
    section = None
    for line in readme.splitlines():
        h = re.match(r"### (.+)", line)
        if h:
            section = h.group(1)
            continue
        m = re.match(r"\| `(.+?)` \| (.*) \|$", line)
        if not m or section not in ("Common params", "Sampling params", "Server-specific params"):
            continue
        flags, help_md = m.group(1), m.group(2)
        help_text = help_md.replace("<br/>", "\n").replace("\\|", "|")
        yield section, flags.replace("\\|", "|"), help_text


def split_flags(flags):
    """`-t, --threads N` -> (["-t", "--threads"], "N")."""
    parts = flags.split(", ")
    last = parts[-1].split(" ", 1)
    args = parts[:-1] + [last[0]]
    hint = last[1] if len(last) > 1 else None
    return args, hint


def wrap(text):
    out = []
    for line in text.split("\n"):
        if len(line) <= WIDTH:
            out.append(line)
            continue
        cur = ""
        for word in line.split():
            if len(cur) + (1 if cur else 0) + len(word) > WIDTH:
                if cur:
                    out.append(cur)
                cur = word
            else:
                cur = cur + (" " if cur else "") + word
        if cur:
            out.append(cur)
    return out


def to_string(args, hint, help_text):
    s = ""
    for i, a in enumerate(args):
        if i == 0:
            if len(args) == 1:
                s += a
            else:
                tmp = a + ", "
                s += tmp + " " * max(0, 7 - len(tmp))
        else:
            s += a + (", " if i != len(args) - 1 else "")
    if hint:
        s += " " + hint
    if len(s) > LEAD - 3:
        s += "\n" + " " * LEAD
    else:
        s += " " * (LEAD - len(s))
    lines = wrap(help_text)
    return s + "".join((l if i == 0 else " " * LEAD + l) + "\n" for i, l in enumerate(lines))


def main():
    readme = open(sys.argv[1], encoding="utf-8").read()
    spec = spec_firsts(open(sys.argv[2], encoding="utf-8").read())
    groups = {"common params": [], "sampling params": [], "speculative params": [], "example-specific params": []}
    for section, flags, help_text in rows(readme):
        args, hint = split_flags(flags)
        text = to_string(args, hint, help_text)
        if section == "Sampling params":
            groups["sampling params"].append(text)
        elif args[0] in spec:
            groups["speculative params"].append(text)
        elif section == "Common params":
            groups["common params"].append(text)
        else:
            groups["example-specific params"].append(text)
    first = True
    out = []
    for header, opts in groups.items():
        if not opts:
            continue
        out.append(("" if first else "\n\n") + f"----- {header} -----\n\n")
        first = False
        out.extend(opts)
    sys.stdout.write("".join(out))


if __name__ == "__main__":
    main()
