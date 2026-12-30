"""Runs a command, passes its output on and names every failed test in the
annotations of GitHub Actions, where they can be read without the whole log.
If something else failed, the annotation shows the end of the output."""
import re
import subprocess
import sys

END = 25
MOST = 9  # GitHub shows ten annotations of a step, one is its exit code.


def failures(lines):
    """The failed tests with what they printed."""
    found, name = {}, None
    for line in lines:
        start = re.match(r"---- (.+) stdout ----$", line)
        if start:
            name = start[1]
            found[name] = []
        elif re.match(r"(failures:|test result:)", line):
            name = None
        elif name and line.strip():
            found[name].append(line)
    return found or {"The command failed": [line for line in lines if line.strip()][-END:]}


def annotation(name, lines):
    text = "\n".join(lines)[:4000]
    for sign, code in (("%", "%25"), ("\r", "%0D"), ("\n", "%0A")):
        text = text.replace(sign, code)
    title = name.replace("%", "%25").replace(":", "%3A").replace(",", "%2C")
    return f"::error title={title}::{text or 'failed without a message'}"


def main():
    command = sys.argv[1:]
    if not command:
        raise SystemExit("usage: report-failures.py COMMAND [ARGUMENT...]")
    lines = []
    with subprocess.Popen(command, stdout=subprocess.PIPE, stderr=subprocess.STDOUT) as process:
        for raw in process.stdout:
            sys.stdout.buffer.write(raw)
            sys.stdout.buffer.flush()
            lines.append(raw.decode("utf-8", "replace").rstrip("\r\n"))
    if process.returncode:
        for name, text in list(failures(lines).items())[:MOST]:
            sys.stdout.buffer.write((annotation(name, text) + "\n").encode())
        sys.stdout.buffer.flush()
    raise SystemExit(process.returncode)


if __name__ == "__main__":
    main()
