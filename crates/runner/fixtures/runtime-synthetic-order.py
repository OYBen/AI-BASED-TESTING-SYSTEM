"""Local effect fixture for the registered synthetic-order tool."""

import argparse
import hashlib
import json
from pathlib import Path
import re
import sqlite3
import sys


ACTION = "fixture.order.create"
ENVIRONMENT = "local_synthetic"
SAFE_ID = re.compile(r"[A-Za-z0-9][A-Za-z0-9_.:-]{0,127}")
PAYLOAD_KEYS = {"action_id", "environment_id", "resource_ref", "operation_id", "project_marker", "quantity"}


class InvalidRequest(ValueError):
    pass


def validate(payload, resource_ref, project_marker):
    if not isinstance(payload, dict) or payload.keys() != PAYLOAD_KEYS:
        raise InvalidRequest("invalid_payload")
    if payload["action_id"] != ACTION or payload["environment_id"] != ENVIRONMENT:
        raise InvalidRequest("wrong_action_or_environment")
    if payload["resource_ref"] != resource_ref or payload["project_marker"] != project_marker:
        raise InvalidRequest("wrong_fixture_scope")
    operation_id = payload["operation_id"]
    if not isinstance(operation_id, str) or not SAFE_ID.fullmatch(operation_id):
        raise InvalidRequest("invalid_operation_id")
    quantity = payload["quantity"]
    if type(quantity) is not int or not 1 <= quantity <= 50:
        raise InvalidRequest("invalid_quantity_parameter")


def apply_effect(db, payload, resource_ref, project_marker):
    validate(payload, resource_ref, project_marker)
    fingerprint = hashlib.sha256(
        json.dumps(payload, sort_keys=True, separators=(",", ":")).encode("utf-8")
    ).hexdigest()
    operation_id = payload["operation_id"]
    db.execute("BEGIN IMMEDIATE")
    try:
        previous = db.execute(
            "SELECT fingerprint, effect_reference FROM operations WHERE operation_id = ?", (operation_id,)
        ).fetchone()
        if previous:
            if previous[0] != fingerprint:
                raise InvalidRequest("operation_conflict")
            result = {"outcome": "succeeded", "effect_reference": previous[1], "replayed": True}
        else:
            effect_reference = "synthetic-order:" + fingerprint
            db.execute("INSERT INTO operations VALUES (?, ?, ?)", (operation_id, fingerprint, effect_reference))
            db.executemany(
                "INSERT INTO orders VALUES (?, ?, ?, ?)",
                [(operation_id, number, resource_ref, project_marker) for number in range(1, payload["quantity"] + 1)],
            )
            result = {"outcome": "succeeded", "effect_reference": effect_reference, "replayed": False}
        db.commit()
        return {"operation_id": operation_id, **result}
    except BaseException:
        db.rollback()
        raise


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--state-dir", type=Path, required=True)
    parser.add_argument("--resource-ref", required=True)
    parser.add_argument("--project-marker", required=True)
    args = parser.parse_args()
    if not all(SAFE_ID.fullmatch(value) and value.startswith("synthetic-")
               for value in (args.resource_ref, args.project_marker)):
        parser.error("fixture resource and project marker must start with synthetic-")
    if not args.state_dir.is_dir():
        parser.error("state directory must already exist")
    db = sqlite3.connect(args.state_dir / "synthetic-orders.sqlite3", timeout=5)
    db.execute("PRAGMA foreign_keys = ON")
    db.executescript("""
        CREATE TABLE IF NOT EXISTS operations (
            operation_id TEXT PRIMARY KEY, fingerprint TEXT NOT NULL, effect_reference TEXT NOT NULL UNIQUE
        );
        CREATE TABLE IF NOT EXISTS orders (
            operation_id TEXT NOT NULL REFERENCES operations(operation_id), ordinal INTEGER NOT NULL,
            resource_ref TEXT NOT NULL, project_marker TEXT NOT NULL, PRIMARY KEY (operation_id, ordinal)
        );
    """)
    try:
        for line in sys.stdin:
            try:
                result = apply_effect(db, json.loads(line), args.resource_ref, args.project_marker)
            except (InvalidRequest, json.JSONDecodeError) as error:
                result = {"outcome": "rejected", "reason": str(error) if isinstance(error, InvalidRequest) else "invalid_json"}
            except sqlite3.Error:
                result = {"outcome": "unknown", "reason": "sqlite_error"}
            print(json.dumps(result), flush=True)
    finally:
        db.close()


if __name__ == "__main__":
    main()
