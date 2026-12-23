#!/usr/bin/env python3
import json
import os
import sys

here = os.path.dirname(os.path.abspath(__file__))
args = sys.argv[1:]


def load(name, otherwise):
    try:
        with open(os.path.join(here, name)) as file:
            return json.load(file)
    except FileNotFoundError:
        return otherwise


def save(name, value):
    with open(os.path.join(here, name), "w") as file:
        json.dump(value, file)


def fields(flag):
    pairs = [args[n + 1] for n, arg in enumerate(args) if arg == flag]
    return dict(pair.split("=", 1) for pair in pairs)


def refuse(why):
    print(f"gh: {why}", file=sys.stderr)
    sys.exit(1)


save("calls", load("calls", []) + [args])
issues = load("issues", [])
links = load("links", {})
path = next((arg for arg in args if arg.startswith("repos/o/r/")), "").removeprefix("repos/o/r/")
path = path.split("?")[0]
if args[:2] == ["api", "graphql"]:
    account = lambda login: {"login": login, "__typename": "User"}
    nodes = [
        {"id": i["node_id"], "author": account(i["by"]), "editor": None, "lastEditedAt": None}
        for i in issues
        if any(arg == f"ids[]={i['node_id']}" for arg in args)
    ]
    print(json.dumps({"data": {"viewer": account("keeper"), "nodes": nodes}}))
elif args[:2] == ["issue", "list"]:
    url = "https://github.test/o/r/issues/"
    shown = [
        {
            "id": i["node_id"],
            "number": i["number"],
            "title": i["title"],
            "body": i["body"],
            "state": "OPEN",
            "url": f"{url}{i['number']}",
            "parent": None,
        }
        for i in issues
    ]
    print(json.dumps(shown))
elif "POST" not in args and path.removeprefix("issues/").isdigit():
    asked = [i for i in issues if i["number"] == int(path.removeprefix("issues/"))]
    print(json.dumps(asked[0])) if asked else refuse("HTTP 404: Not Found")
elif "POST" not in args:
    if "--paginate" not in args:
        refuse("a list was read without all its pages")
    listed = issues if path == "issues" else [i for i in issues if i["id"] in links.get(path, [])]
    print("".join(json.dumps([i]) for i in listed) or "[]")
else:
    fault = load("fault", {})
    fault["write"] = fault.get("write", 0) - 1
    save("fault", fault)
    if fault["write"] == 0 and not fault["lands"]:
        refuse("HTTP 422: refused")
    if path == "issues":
        sent = fields("-f")
        number = 100 + len(issues)
        made = {
            "id": 9000 + number,
            "node_id": f"I_wf_{number}",
            "number": number,
            "title": sent["title"],
            "body": sent["body"],
            "labels": [{"name": sent["labels[]"]}] if "labels[]" in sent else [],
            "by": "keeper",
        }
        save("issues", issues + [made])
        print(json.dumps(made))
    else:
        (added,) = fields("-F").values()
        there = links.setdefault(path, [])
        if int(added) in there:
            refuse("HTTP 422: the link is there already")
        there.append(int(added))
        save("links", links)
    if fault["write"] == 0:
        refuse("the answer was lost")
