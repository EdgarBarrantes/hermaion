"""Runs one Python extension for Hermaion: python3 host.py <file>

Talks to Hermaion in JSON, one message per line, on stdin and stdout. GUIDE.md describes it.
"""
import base64
import builtins
import importlib.util
import inspect
import itertools
import json
import os
import re
import sys
import threading
import traceback
import typing
from concurrent.futures import Future, ThreadPoolExecutor
from urllib.parse import quote, urlsplit

# The pipes belong to Hermaion: whatever the extension, or a program it starts, prints goes to
# the log instead.
_in = os.fdopen(os.dup(0), "rb")
_out = os.fdopen(os.dup(1), "wb")
os.dup2(os.open(os.devnull, os.O_RDONLY), 0)
os.dup2(2, 1)
sys.stdout = sys.stderr
_writing = threading.Lock()
# What stays as it is in a path.
_SAFE = "%/:?#[]@!$&'()*+,;=-._~"


def _say(message):
    line = json.dumps(message, default=str).encode() + b"\n"
    with _writing:
        _out.write(line)
        _out.flush()


def _one_line(v):
    return re.sub(r"[\r\n]+", " ", str(v))


class Headers:
    """Headers in the order received. Names are matched whatever their case."""

    def __init__(self, lines):
        self._lines = lines

    def get(self, name, default=None):
        return next((v for n, v in self._lines if n.lower() == name.lower()), default)

    def get_all(self, name):
        return [v for n, v in self._lines if n.lower() == name.lower()]

    def append(self, name, value):
        self._lines.append((_one_line(name), _one_line(value)))

    def __getitem__(self, name):
        value = self.get(name)
        if value is None:
            raise KeyError(name)
        return value

    def __setitem__(self, name, value):
        out, done = [], False
        for n, v in self._lines:
            if n.lower() != name.lower():
                out.append((n, v))
            elif not done:
                out.append((n, _one_line(value)))
                done = True
        self._lines = out
        if not done:
            self.append(name, value)

    def __delitem__(self, name):
        self._lines = [(n, v) for n, v in self._lines if n.lower() != name.lower()]

    def __contains__(self, name):
        return self.get(name) is not None

    def __iter__(self):
        return iter(list(self._lines))

    def __str__(self):
        return "".join(f"{n}: {v}\r\n" for n, v in self._lines)


class Message:
    """A request or a response. Change `body`, `headers` and the rest in place."""

    def __init__(self, data):
        lines = re.split(r"\r?\n", re.sub(r"(\r?\n)+$", "", data["head"]))
        self.first_line = lines[0]
        headers = []
        for line in lines[1:]:
            name, colon, value = line.partition(":")
            if colon and name and not line[0].isspace():
                headers.append((name, value.strip()))
            elif headers:  # A folded line belongs to the one before it.
                headers[-1] = (headers[-1][0], headers[-1][1] + " " + line.strip())
        self.headers = Headers(headers)
        self._read = (self.first_line, str(self.headers))
        b64 = data.get("body_b64")
        # False when the body is a stream, or too large to be shown here.
        self.has_body = b64 is not None
        self._bytes = base64.b64decode(b64 or "")
        self._changed = False

    @property
    def bytes(self):
        return self._bytes

    @bytes.setter
    def bytes(self, value):
        self._bytes = builtins.bytes(value)
        self._changed = True

    def _encoding(self):
        try:
            self._bytes.decode("utf-8")
            return "utf-8"
        except UnicodeDecodeError:
            return "latin-1"

    @property
    def body(self):
        """The body as text. Bytes that are not UTF-8 are read as Latin-1, and written back so."""
        return self._bytes.decode(self._encoding())

    @body.setter
    def body(self, text):
        try:
            self.bytes = str(text).encode(self._encoding())
        except UnicodeEncodeError:
            self.bytes = str(text).encode("utf-8", "replace")

    def json(self):
        return json.loads(self._bytes)

    def _changes(self):
        out = {}
        first = _one_line(self.first_line)
        if (first, str(self.headers)) != self._read:
            out["head"] = f"{first}\r\n{self.headers}\r\n"
        if self._changed:
            out["body_b64"] = base64.b64encode(self._bytes).decode()
        return out or None


def _word(i, clean=str):
    def read(self):
        words = self.first_line.split(" ")
        return words[i] if i < len(words) else ""

    def write(self, value):
        words = self.first_line.split(" ")
        words[i] = clean(value)
        self.first_line = " ".join(words)

    return property(read, write)


class Request(Message):
    method = _word(0)
    #: Path and query, such as /search?q=1
    path = _word(1, lambda v: quote(str(v), safe=_SAFE))


class Response(Message):
    @property
    def status(self):
        return int(self.first_line.split(" ")[1])

    @status.setter
    def status(self, value):
        self.first_line = re.sub(r"^(\S+ )\d+", rf"\g<1>{int(value)}", self.first_line)


class Flow:
    """One recorded request and its response."""

    def __init__(self, data):
        self.request = self.response = None
        for key, value in data.items():
            setattr(self, key, value)
        if self.request is not None:
            self.request = Request(self.request)
        if self.response is not None:
            self.response = Response(self.response)
        usual = 443 if self.scheme == "https" else 80
        host = f"[{self.host}]" if ":" in self.host and self.host[0] != "[" else self.host
        port = "" if self.port == usual else f":{self.port}"
        self.url = f"{self.scheme}://{host}{port}{self.path}"

    def flag(self, text, color="yellow"):
        _ask("flag", {"flow_id": self.id, "text": str(text), "color": color})

    def __repr__(self):
        return f"<flow {self.id} {self.method} {self.url} {self.status}>"


_asks = itertools.count(1)
_waiting = {}


def _ask(what, data):
    n, answer = next(_asks), Future()
    _waiting[n] = answer
    _say({"ask": n, "do": what, "data": data})
    return answer.result()


class Hermaion:
    def send(self, url, method="GET", headers=None, body=b""):
        """Sends a request and gives back the finished flow. The site has to be in scope."""
        u = urlsplit(url)
        headers = Headers([])._fill(headers or {})
        if isinstance(body, (dict, list)):
            body = json.dumps(body)
            if "Content-Type" not in headers:
                headers["Content-Type"] = "application/json"
        if "Host" not in headers:
            headers._lines.insert(0, ("Host", u.netloc.rpartition("@")[2]))
        path = (u.path or "/") + (f"?{u.query}" if u.query else "")
        head = f"{_one_line(method)} {quote(path, safe=_SAFE)} HTTP/1.1\r\n{headers}\r\n"
        raw = head.encode() + (body.encode() if isinstance(body, str) else body)
        port = u.port or (443 if u.scheme == "https" else 80)
        target = {"scheme": u.scheme, "host": u.hostname or "", "port": port}
        return Flow(_ask("send", {"target": target, "raw_b64": base64.b64encode(raw).decode()}))

    def flow(self, id):
        """One flow from History, with its request and response."""
        return Flow(_ask("flow", {"id": int(id)}))

    def flows(self, **filter):
        """Flows from History, newest first, without their messages.

        Filters: host, method, status, q, limit..."""
        return [Flow(f) for f in _ask("flows", filter)]

    def log(self, *a):
        print(*a, file=sys.stderr)


def _fill(self, headers):
    for n, v in headers.items() if isinstance(headers, dict) else headers:
        self.append(n, v)
    return self


Headers._fill = _fill
builtins.hermaion = Hermaion()


def _explain(e):
    """The error and where in the extension it happened, without the lines of this file."""
    frames = [f for f in traceback.extract_tb(e.__traceback__) if f.filename != __file__ and "importlib" not in f.filename]
    lines = [f"{type(e).__name__}: {e}"]
    lines += [f"    at line {f.lineno} of {os.path.basename(f.filename)}: {f.line}" for f in frames[-4:]]
    return "\n".join(lines)


_TYPES = {str: "string", int: "integer", float: "number", bool: "boolean", list: "array", dict: "object"}


def _describe(name, function):
    properties, required = {}, []
    try:
        hints = typing.get_type_hints(function)
    except Exception:
        hints = {}
    for p in inspect.signature(function).parameters.values():
        if p.kind in (p.VAR_KEYWORD, p.VAR_POSITIONAL):
            continue
        hint = hints.get(p.name, type(p.default) if p.default not in (p.empty, None) else str)
        kind = _TYPES.get(typing.get_origin(hint) or hint)
        properties[p.name] = {"type": kind} if kind else {}
        if p.default is p.empty:
            required.append(p.name)
    schema = {"type": "object", "properties": properties, "required": required}
    return {"name": name, "description": inspect.getdoc(function) or "", "input": schema}


def _main(file):
    sys.path.insert(0, os.path.dirname(os.path.abspath(file)))
    try:
        spec = importlib.util.spec_from_file_location("extension", file)
        ext = importlib.util.module_from_spec(spec)
        sys.modules["extension"] = ext
        spec.loader.exec_module(ext)
    except BaseException as e:
        _say({"fatal": _explain(e)})
        os._exit(1)
    hooks = {h: getattr(ext, h) for h in ("flow", "request", "response") if callable(getattr(ext, h, None))}
    tools = {n[5:]: f for n, f in vars(ext).items() if n.startswith("tool_") and callable(f)}
    _say({"hello": {"hooks": list(hooks), "tools": [_describe(n, f) for n, f in tools.items()]}})

    def change(hook, message, flow):
        message.flow = Flow(flow)
        message.url = message.flow.url
        hook(message)
        return message._changes()

    calls = {
        "flow": lambda d: hooks["flow"](Flow(d)) and None,
        "request": lambda d: change(hooks["request"], Request(d), d["flow"]),
        "response": lambda d: change(hooks["response"], Response(d), d["flow"]),
        "tool": lambda d: tools[d["name"]](**d["arguments"]),
    }

    def run(m):
        try:
            _say({"id": m["id"], "result": calls[m["call"]](m["data"])})
        except BaseException as e:
            _say({"id": m["id"], "error": _explain(e)})

    # Flows one after another, in order. The rest side by side, since a page is waiting.
    in_order, side_by_side = ThreadPoolExecutor(1), ThreadPoolExecutor(8)
    for line in _in:
        m = json.loads(line)
        if "ask" in m:
            answer = _waiting.pop(m["ask"], None)
            if answer and "error" in m:
                answer.set_exception(RuntimeError(m["error"]))
            elif answer:
                answer.set_result(m["result"])
        else:
            (in_order if m["call"] == "flow" else side_by_side).submit(run, m)
    os._exit(0)


_main(sys.argv[1])
