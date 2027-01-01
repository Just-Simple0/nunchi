"""Read installed metadata without importing the bridge or loading its keys."""

import json
import re
import sys
from importlib.metadata import PackageNotFoundError, distribution


def installed(name: str) -> str:
    """Report only the version or Git revision, never the installation URL."""
    try:
        package = distribution(name)
        if name == "dots-bridge":
            origin = json.loads(package.read_text("direct_url.json") or "{}")
            vcs = origin["vcs_info"]
            value = vcs["commit_id"] if vcs["vcs"] == "git" else None
        else:
            value = package.version
    except PackageNotFoundError:
        return "missing"
    except (OSError, ValueError, KeyError, TypeError):
        return "unknown"
    if isinstance(value, str) and re.fullmatch(r"[a-zA-Z0-9._+!-]{1,96}", value):
        return value
    return "unknown"


print(json.dumps([installed(name) for name in sys.argv[1:]]))
