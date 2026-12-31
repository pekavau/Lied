#!/usr/bin/env python3
"""Tests check.sh with changes to the real docs/openapi.json (#156).

Pins what counts as breaking, so that a new version of the tool or a changed
rule cannot quietly let something through.
"""

import copy
import json
import pathlib
import subprocess
import sys
import tempfile
from concurrent.futures import ThreadPoolExecutor

HERE = pathlib.Path(__file__).resolve().parent
BASE = HERE.parent.parent / "docs" / "openapi.json"
PARTS = "/v1/me/parts"

breaking, harmless = {}, {}


def change(kind, name):
    def register(function):
        kind[name] = function

    return register


def schema(spec, name):
    return spec["components"]["schemas"][name]


def query(name, required):
    return {"name": name, "in": "query", "required": required, "schema": {"type": "string"}}


@change(breaking, "operation removed")
def _(spec):
    del spec["paths"][PARTS]


@change(breaking, "response field removed")
def _(spec):
    del schema(spec, "MyPartItem")["properties"]["label"]
    schema(spec, "MyPartItem")["required"].remove("label")


@change(breaking, "optional response field removed")
def _(spec):
    del schema(spec, "MyPart")["properties"]["acknowledgedAt"]


@change(breaking, "response field renamed")
def _(spec):
    item = schema(spec, "MyPartItem")
    item["properties"]["number"] = item["properties"].pop("label")
    item["required"] = ["number" if r == "label" else r for r in item["required"]]


@change(breaking, "type of a response field changed")
def _(spec):
    schema(spec, "MyPartItem")["properties"]["label"]["type"] = "integer"


@change(breaking, "response field may be null")
def _(spec):
    schema(spec, "MyPartItem")["properties"]["label"]["type"] = ["string", "null"]


@change(breaking, "response field may be missing")
def _(spec):
    schema(spec, "MyPartItem")["required"].remove("label")


@change(breaking, "new required request field")
def _(spec):
    schema(spec, "CreateOrgRequest")["properties"]["city"] = {"type": "string"}
    schema(spec, "CreateOrgRequest")["required"].append("city")


@change(breaking, "request field removed")
def _(spec):
    del schema(spec, "UpdateOrgRequest")["properties"]["accentColor"]


@change(breaking, "query parameter removed")
def _(spec):
    operation = spec["paths"][PARTS]["get"]
    operation["parameters"] = [p for p in operation["parameters"] if p["name"] != "limit"]


@change(breaking, "new required query parameter")
def _(spec):
    spec["paths"][PARTS]["get"]["parameters"].append(query("x", True))


@change(breaking, "allowed value removed")
def _(spec):
    schema(spec, "CollectionType")["enum"].pop()


@change(breaking, "value a client only receives renamed")
def _(spec):
    values = schema(spec, "FileFormat")["enum"]
    values[values.index("pdf")] = "PDF"


@change(breaking, "error status changed")
def _(spec):
    responses = spec["paths"]["/v1/app-passwords"]["post"]["responses"]
    responses["422"] = responses.pop("409")


@change(harmless, "new value")
def _(spec):
    schema(spec, "CollectionType")["enum"].append("pool")


@change(harmless, "new response field")
def _(spec):
    schema(spec, "MyPartItem")["properties"]["color"] = {"type": "string"}
    schema(spec, "MyPartItem")["required"].append("color")


@change(harmless, "new optional request field")
def _(spec):
    schema(spec, "CreateOrgRequest")["properties"]["city"] = {"type": ["string", "null"]}


@change(harmless, "new operation")
def _(spec):
    new = copy.deepcopy(spec["paths"][PARTS])
    new["get"]["operationId"] = "something_new"
    spec["paths"][PARTS + "/new"] = new


@change(harmless, "new optional query parameter")
def _(spec):
    spec["paths"][PARTS]["get"]["parameters"].append(query("x", False))


@change(harmless, "other words")
def _(spec):
    schema(spec, "MyPartItem")["description"] = "Something else."
    spec["info"]["version"] = "99.0.0"


def deprecate(spec):
    """Announces the end of everything the cases remove, for a day long gone."""
    gone = {"deprecated": True, "x-sunset": "2020-01-01"}
    operation = spec["paths"][PARTS]["get"]
    operation.update(gone)
    for parameter in operation["parameters"]:
        parameter.update(gone)
    schema(spec, "UpdateOrgRequest")["properties"]["accentColor"].update(gone)
    schema(spec, "MyPartItem")["properties"]["label"].update(gone)


def check(folder, name, spec, exceptions=None, base=BASE):
    """Whether check.sh lets the changed spec pass, and what it printed."""
    path = folder / f"{name}.json"
    path.write_text(json.dumps(spec))
    command = [HERE / "check.sh", base, path] + ([exceptions] if exceptions else [])
    result = subprocess.run(command, capture_output=True, text=True, timeout=60)
    return result.returncode == 0, result.stdout + result.stderr


def main():
    base = json.loads(BASE.read_text())
    failures = []
    with tempfile.TemporaryDirectory() as temporary:
        folder = pathlib.Path(temporary)

        def run(case):
            name, function, expected = case
            spec = copy.deepcopy(base)
            function(spec)
            if spec == base:
                return f"{name}: changes nothing, adapt the test"
            passed, output = check(folder, name, spec)
            if passed != expected:
                return f"{name}: {'passed' if passed else 'failed'}\n{output}"
            # Failing because of a broken call would look the same.
            if not expected and "/v1/" not in output:
                return f"{name}: does not say what broke\n{output}"
            return None

        cases = [(n, f, False) for n, f in breaking.items()]
        cases += [(n, f, True) for n, f in harmless.items()]
        with ThreadPoolExecutor(4) as pool:
            failures += [f for f in pool.map(run, cases) if f]

        # Announcing a removal does not reach an installed app either.
        announced = copy.deepcopy(base)
        deprecate(announced)
        old = folder / "announced.json"
        old.write_text(json.dumps(announced))
        for name in [
            "operation removed",
            "query parameter removed",
            "request field removed",
            "response field removed",
        ]:
            spec = copy.deepcopy(announced)
            breaking[name](spec)
            if check(folder, "deprecated", spec, base=old)[0]:
                failures.append(f"{name}: passed after a deprecation")

        # An exception lets exactly its change pass, and only with a reason.
        spec = copy.deepcopy(base)
        breaking["response field may be missing"](spec)
        _, output = check(folder, "exception", spec)
        line = next(l for l in output.splitlines() if "in API " in l)
        line = line.split("in API ", 1)[1].split(" [", 1)[0]
        entry = folder / "exceptions.txt"
        shipped = (HERE / "exceptions.txt").read_text()
        for text, expected in [
            (f"# Why.\n{line}\n", True),
            (f"{line}\n", False),
            (f"{shipped}{line}\n", False),
            (f"{shipped}# Why.\n{line}\n", True),
            (f"# Why.\nGET /v1/other something\n{line}\n", False),
        ]:
            entry.write_text(text)
            passed, output = check(folder, "exception", spec, entry)
            if passed != expected:
                failures.append(f"exception {text!r}: passed={passed}\n{output}")
        breaking["operation removed"](spec)
        entry.write_text(f"# Why.\n{line}\n")
        if check(folder, "exception", spec, entry)[0]:
            failures.append("an exception let another change pass")

    print("\n".join(failures) or f"{len(cases)} changes judged as expected")
    return 1 if failures else 0


if __name__ == "__main__":
    sys.exit(main())
