#!/usr/bin/env python3
import fcntl
import json
import os
import sys

state = os.environ["FAKE_GH_STATE"]
args = sys.argv[1:]


def flag(name):
    return args[args.index(name) + 1] if name in args else None


def fields(issue):
    wanted = (flag("--json") or "").split(",")
    return {name: issue[name] for name in wanted if name in issue}


with open(os.path.join(state, "lock"), "w") as lock:
    fcntl.flock(lock, fcntl.LOCK_EX)
    with open(os.path.join(state, "calls"), "a") as calls:
        calls.write(json.dumps(args) + "\n")
    path = os.path.join(state, "issues.json")
    with open(path) as file:
        issues = json.load(file)
    if os.path.exists(os.path.join(state, "unreachable")):
        print("error connecting to api.github.com", file=sys.stderr)
        sys.exit(1)
    command = args[:2]
    if command == ["issue", "list"]:
        search = flag("--search") or ""
        label = search[len("label:"):] if search.startswith("label:") else None
        shown = [
            fields(issue)
            for issue in reversed(issues)
            if issue["state"] == "OPEN"
            and (label is None or any(l["name"] == label for l in issue["labels"]))
        ]
        print(json.dumps(shown))
    elif command == ["issue", "view"]:
        number = int(args[2])
        print(json.dumps(fields(next(i for i in issues if i["number"] == number))))
    elif command == ["issue", "comment"]:
        number = int(args[2])
        next(i for i in issues if i["number"] == number)["comments"].append(flag("--body"))
    elif command == ["issue", "close"]:
        number = int(args[2])
        issue = next(i for i in issues if i["number"] == number)
        issue["state"] = "CLOSED"
        issue["comments"].append(flag("--comment"))
    else:
        print(f"the fake gh does not know {' '.join(args)}", file=sys.stderr)
        sys.exit(2)
    with open(path, "w") as file:
        json.dump(issues, file)
