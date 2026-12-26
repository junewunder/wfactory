#!/usr/bin/env python3
import datetime
import fcntl
import json
import os
import subprocess
import sys

state = os.environ["FAKE_GH_STATE"]
origin = os.environ["FAKE_GH_ORIGIN"]
args = sys.argv[1:]
project = "wf-test/no-such-repo"


def flag(name):
    return args[args.index(name) + 1] if name in args else None


def fields(item):
    wanted = (flag("--json") or "").split(",")
    return {name: item[name] for name in wanted if name in item}


def now():
    return datetime.datetime.now(datetime.timezone.utc).strftime("%Y-%m-%dT%H:%M:%SZ")


def branch_tip(branch):
    ran = subprocess.run(
        ["git", "--git-dir", origin, "rev-parse", "--verify", "--quiet", f"refs/heads/{branch}"],
        capture_output=True,
        text=True,
    )
    return ran.stdout.strip() if ran.returncode == 0 else None


def url_of(number):
    return f"https://github.test/{project}/pull/{number}"


def shown(pr):
    return {
        "number": pr["number"],
        "url": url_of(pr["number"]),
        "author": {"login": "keeper"},
        "state": pr["state"],
        "isDraft": pr["draft"],
        "headRefName": pr["branch"],
        "isCrossRepository": False,
        "headRefOid": branch_tip(pr["branch"]) or "",
        "createdAt": pr["created"],
        "mergeCommit": None,
        "mergeable": "MERGEABLE",
        "statusCheckRollup": [],
        "reviews": [],
        "comments": [],
    }


def pr_numbered(prs, said):
    number = int(said.rstrip("/").split("/")[-1])
    return next(pr for pr in prs if pr["number"] == number)


with open(os.path.join(state, "lock"), "w") as lock:
    fcntl.flock(lock, fcntl.LOCK_EX)
    with open(os.path.join(state, "calls"), "a") as calls:
        calls.write(json.dumps(args) + "\n")
    issues_path = os.path.join(state, "issues.json")
    prs_path = os.path.join(state, "prs.json")
    with open(issues_path) as file:
        issues = json.load(file)
    prs = []
    if os.path.exists(prs_path):
        with open(prs_path) as file:
            prs = json.load(file)
    if args[:2] == ["auth", "token"]:
        token_path = os.path.join(state, "token")
        if os.path.exists(token_path):
            with open(token_path) as file:
                print(file.read())
        in_keyring = os.path.exists(os.path.join(state, "in_keyring"))
        no_session = os.environ.get("DBUS_SESSION_BUS_ADDRESS") == "disabled:"
        if os.path.exists(os.path.join(state, "signed_out")) or (in_keyring and no_session):
            print("no oauth token found for " + flag("--hostname"), file=sys.stderr)
            sys.exit(1)
        sys.exit(0)
    if os.path.exists(os.path.join(state, "unreachable")):
        print("error connecting to api.github.com", file=sys.stderr)
        sys.exit(1)
    command = args[:2]
    if command == ["issue", "list"]:
        search = flag("--search") or ""
        label = search[len("label:"):] if search.startswith("label:") else None
        listed = [
            fields(issue)
            for issue in reversed(issues)
            if issue["state"] == "OPEN"
            and (label is None or any(l["name"] == label for l in issue["labels"]))
        ]
        print(json.dumps(listed))
    elif command == ["issue", "view"]:
        number = int(args[2])
        issue = next(i for i in issues if i["number"] == number)
        repo = flag("--repo")
        closes = f"Closes {repo}#{number}"
        issue = dict(
            issue,
            closedByPullRequestsReferences=[
                {"number": pr["number"], "url": url_of(pr["number"])}
                for pr in prs
                if pr["state"] == "OPEN" and closes in pr["body"].splitlines()
            ],
        )
        print(json.dumps(fields(issue)))
    elif command == ["issue", "comment"]:
        number = int(args[2])
        next(i for i in issues if i["number"] == number)["comments"].append(flag("--body"))
    elif command == ["issue", "close"]:
        number = int(args[2])
        issue = next(i for i in issues if i["number"] == number)
        issue["state"] = "CLOSED"
        issue["comments"].append(flag("--comment"))
    elif command == ["pr", "list"]:
        branch = flag("--head")
        wanted = flag("--state") or "open"
        listed = [
            fields(shown(pr))
            for pr in prs
            if pr["branch"] == branch
            and (wanted == "all" or (pr["state"] == "OPEN") == (wanted == "open"))
        ]
        print(json.dumps(listed))
    elif command == ["pr", "view"]:
        print(json.dumps(shown(pr_numbered(prs, args[2]))))
    elif command == ["api", f"repos/{project}/collaborators/keeper/permission"]:
        print(json.dumps({"permission": "write", "role_name": "write"}))
    elif args[0] == "api" and args[1].startswith("repos/{owner}/{repo}/pulls/"):
        pr = pr_numbered(prs, args[1])
        print(json.dumps({"state": pr["state"].lower(), "merged": False}))
    elif command == ["pr", "create"]:
        branch = flag("--head")
        if branch_tip(branch) is None:
            print(f"pull request create failed: head branch {branch} does not exist", file=sys.stderr)
            sys.exit(1)
        if any(pr["branch"] == branch and pr["state"] == "OPEN" for pr in prs):
            print(f'a pull request for branch "{branch}" already exists', file=sys.stderr)
            sys.exit(1)
        number = len(prs) + 1
        prs.append(
            {
                "number": number,
                "branch": branch,
                "state": "OPEN",
                "draft": "--draft" in args,
                "title": flag("--title"),
                "body": flag("--body") or "",
                "created": now(),
            }
        )
        print(url_of(number))
    elif command == ["pr", "close"]:
        pr_numbered(prs, args[2])["state"] = "CLOSED"
    else:
        print(f"the fake gh does not know {' '.join(args)}", file=sys.stderr)
        sys.exit(2)
    with open(issues_path, "w") as file:
        json.dump(issues, file)
    with open(prs_path, "w") as file:
        json.dump(prs, file)
