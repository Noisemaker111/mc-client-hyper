"""The shared offline YAML parser the workflow tests import (ROOT, yaml)."""
from pathlib import Path
import sys

ROOT = Path(__file__).resolve().parents[1]
# Use the same offline parser as the repository guard, not a runner package.
sys.path.insert(0, str(ROOT / "tools/ci/vendor/pyyaml-6.0.3.zip"))
import yaml  # noqa: E402,F401
