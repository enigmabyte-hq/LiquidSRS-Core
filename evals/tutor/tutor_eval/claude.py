"""Claude through the Anthropic SDK: the model under test, and the model that plays the learner.

No fallback model is set on purpose. A run scores one named model, so a request that another
model answered would score the wrong one; a refusal ends the run and is recorded as one.
"""

import json
import threading
import time
from dataclasses import dataclass, field

MAX_TOKENS = 16000


class Refused(Exception):
    """The model declined the request."""


class Truncated(Exception):
    """The answer hit the token limit before it ended."""


class WrongModel(Exception):
    """Another model answered than the one asked for."""


@dataclass
class Reply:
    content: list
    stop_reason: str
    model: str
    usage: dict = field(default_factory=dict)


def usage_of(response):
    usage = response.usage
    return {
        name: getattr(usage, name, 0) or 0
        for name in ("input_tokens", "output_tokens", "cache_read_input_tokens", "cache_creation_input_tokens")
    }


class Calls:
    """Every request and response of a run, one JSON line each, so a run can be read in full later."""

    def __init__(self, path):
        self.path = path
        self.lock = threading.Lock()

    def write(self, role, request, response=None, error=None):
        line = {"at": time.time(), "role": role, "request": request, "response": response, "error": error}
        with self.lock, self.path.open("a") as file:
            file.write(json.dumps(line, default=_plain) + "\n")


def _plain(value):
    return value.model_dump(mode="json") if hasattr(value, "model_dump") else str(value)


class Claude:
    def __init__(self, model, effort=None, calls=None, role="tutor"):
        import anthropic  # Installed only where real models are run: pip install -r requirements.txt

        self.model = model
        self.effort = effort
        self.calls = calls
        self.role = role
        self.client = anthropic.Anthropic(max_retries=4, timeout=600.0)

    def _create(self, **request):
        if self.effort:
            request["output_config"] = {**request.get("output_config", {}), "effort": self.effort}
        request = {"model": self.model, "max_tokens": MAX_TOKENS, "cache_control": {"type": "ephemeral"}, **request}
        try:
            response = self.client.messages.create(**request)
        except Exception as error:
            if self.calls:
                self.calls.write(self.role, request, error=repr(error))
            raise
        if self.calls:
            self.calls.write(self.role, request, response=response)
        if not response.model.startswith(self.model):
            raise WrongModel(f"asked {self.model}, answered by {response.model}")
        if response.stop_reason == "refusal":
            raise Refused(f"{self.model} declined")
        if response.stop_reason == "max_tokens":
            raise Truncated(f"{self.model} hit {MAX_TOKENS} tokens")
        return response

    def reply(self, system, tools, messages):
        """One answer in a conversation with tools. The caller sends `content` back unchanged."""
        response = self._create(system=system, tools=tools, messages=messages)
        return Reply(response.content, response.stop_reason, response.model, usage_of(response))

    def structured(self, system, prompt, schema):
        """One answer as JSON that follows the schema."""
        response = self._create(
            system=system,
            messages=[{"role": "user", "content": prompt}],
            output_config={"format": {"type": "json_schema", "schema": schema}},
        )
        text = next(block.text for block in response.content if block.type == "text")
        return json.loads(text), usage_of(response)
