"""The LiquidSRS MCP server as the eval reaches it: one JSON request per call, with a learner's token."""

import json
import subprocess
import time
import urllib.error
import urllib.request
import uuid
from dataclasses import dataclass

PROTOCOL = "2025-06-18"
MOST_WAITS = 5


class ServerError(Exception):
    """The server could not be reached or answered something that is not MCP."""


@dataclass
class Outcome:
    """What a tool call answered: the text an assistant reads, and the same as data."""

    text: str
    data: dict
    refused: bool


class Server:
    def __init__(self, url, token, sleep=time.sleep):
        self.url = url
        self.token = token
        self.sleep = sleep

    def instructions(self):
        result = self._ask(
            "initialize",
            {"protocolVersion": PROTOCOL, "capabilities": {}, "clientInfo": {"name": "tutor-eval", "version": "1"}},
        )
        return result.get("result", {}).get("instructions", "")

    def tools(self):
        """The server's tools in the shape the Messages API takes."""
        listed = self._ask("tools/list", {}).get("result", {}).get("tools", [])
        return [
            {"name": tool["name"], "description": tool.get("description", ""), "input_schema": tool["inputSchema"]}
            for tool in listed
        ]

    def call(self, name, arguments):
        answer = self._ask("tools/call", {"name": name, "arguments": arguments})
        if "error" in answer:
            return Outcome(str(answer["error"].get("message", answer["error"])), {}, True)
        result = answer.get("result", {})
        text = "\n".join(part.get("text", "") for part in result.get("content", []) if part.get("type") == "text")
        return Outcome(text, result.get("structuredContent") or {}, bool(result.get("isError")))

    def _ask(self, method, params):
        body = json.dumps({"jsonrpc": "2.0", "id": 1, "method": method, "params": params}).encode()
        request = urllib.request.Request(
            self.url,
            data=body,
            headers={
                "authorization": f"Bearer {self.token}",
                "content-type": "application/json",
                "accept": "application/json, text/event-stream",
            },
        )
        for attempt in range(MOST_WAITS + 1):
            try:
                with urllib.request.urlopen(request, timeout=60) as response:
                    return _json(response.read().decode())
            except urllib.error.HTTPError as error:
                if error.code == 429 and attempt < MOST_WAITS:
                    self.sleep(_wait(error.headers.get("retry-after"), attempt))
                    continue
                raise ServerError(f"{method} answered {error.code}: {error.read().decode()[:300]}") from error
            except urllib.error.URLError as error:
                raise ServerError(f"{self.url} can't be reached: {error.reason}") from error
        raise ServerError(f"{method} was rate limited {MOST_WAITS} times")


def _wait(retry_after, attempt):
    try:
        return min(float(retry_after), 60.0) + 0.5
    except (TypeError, ValueError):
        return min(2.0**attempt, 60.0)


def _json(text):
    """A JSON answer, or the last message of an event stream."""
    text = text.strip()
    if text.startswith("{"):
        return json.loads(text)
    messages = [line[5:].strip() for line in text.splitlines() if line.startswith("data:")]
    if not messages:
        raise ServerError(f"the server answered something that is not JSON: {text[:200]}")
    return json.loads(messages[-1])


def new_learner(command, cwd):
    """Runs the command that makes a learner and prints their token on its first line."""
    email = f"eval-{uuid.uuid4().hex[:12]}@example.com"
    done = subprocess.run(
        command.replace("{email}", email), shell=True, cwd=cwd, capture_output=True, text=True, check=False
    )
    lines = done.stdout.strip().splitlines()
    if done.returncode != 0 or not lines:
        raise ServerError(f"`{command}` made no learner: {done.stderr.strip()[-300:]}")
    return lines[0].strip()
