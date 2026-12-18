"""Anthropic Messages API (streaming SSE) over httpx."""

from __future__ import annotations

import asyncio
import sys
import time
from typing import AsyncIterator, Sequence

from ._http import sse_json
from .base import Frame, Message, ProviderError, StreamTiming, ToolSpec

API_VERSION = "2023-06-01"


EFFORTS = ("low", "medium", "high")
# A planner turn that has sent nothing to do after this long is given up, with
# a message, instead of leaving the user in front of a screen where nothing
# happens. Seen on a real PC: twice a first turn was still silent after 45 s
# and the run log could not say why, so every SLOW_NOTE_S of waiting is also
# written to the brain's error log, with whether the model was thinking.
FIRST_TEXT_LIMIT_S = 25.0
SLOW_NOTE_S = 5.0
# Models whose endpoint refused the effort setting in this process: not asked again.
_NO_EFFORT: set[tuple[str, str]] = set()


def build_payload(
    model: str, messages: list[Message], images: Sequence[Frame], max_tokens: int, effort: str = ""
) -> dict:
    system = "\n\n".join(m.content for m in messages if m.role == "system")
    convo: list[dict] = []
    for m in messages:
        if m.role == "system":
            continue
        convo.append({"role": m.role, "content": [{"type": "text", "text": m.content}]})
    if images:
        if not convo or convo[-1]["role"] != "user":
            convo.append({"role": "user", "content": []})
        blocks = [
            {"type": "image", "source": {"type": "base64", "media_type": f.mime, "data": f.b64()}} for f in images
        ]
        # Images before the text of the last user turn, as Anthropic recommends.
        convo[-1]["content"] = blocks + convo[-1]["content"]
    payload = {"model": model, "max_tokens": max_tokens, "messages": convo, "stream": True}
    if system:
        # Prompt caching (Claude API, "Prompt caching"): the system prompt is
        # the same on every turn, so it is read from the cache (5 minutes,
        # renewed by each use) instead of being processed again.
        payload["system"] = [{"type": "text", "text": system, "cache_control": {"type": "ephemeral"}}]
    if effort in EFFORTS:
        # output_config.effort (Claude API, "Effort"): how much the model thinks.
        payload["output_config"] = {"effort": effort}
    return payload


class AnthropicProvider:
    supports_images = True
    supports_audio_in = False

    def __init__(self, model: str, api_key: str | None, base_url: str, effort: str = ""):
        self.effort = effort if effort in EFFORTS and (base_url, model) not in _NO_EFFORT else ""
        self.model = model
        self.name = f"anthropic:{model}"
        self._key = api_key
        self.base_url = base_url
        self.timing = StreamTiming()

    async def stream(
        self,
        messages: list[Message],
        *,
        images: Sequence[Frame] = (),
        tools: Sequence[ToolSpec] = (),
        max_tokens: int = 800,
    ) -> AsyncIterator[str]:
        if not self._key:
            raise ProviderError("no Anthropic API key (set ANTHROPIC_API_KEY)")
        self.timing = StreamTiming()
        headers = {"x-api-key": self._key, "anthropic-version": API_VERSION, "content-type": "application/json"}
        payload = build_payload(self.model, messages, images, max_tokens, self.effort)
        events = sse_json(
            f"{self.base_url}/messages", headers=headers, payload=payload, timing=self.timing, base_url=self.base_url
        )
        if self.effort:
            events = self._without_effort_if_refused(events, headers, payload)
        started = time.monotonic()
        thinking, noted = False, 0.0
        stream = events.__aiter__()
        while True:
            waited = time.monotonic() - started
            silent = self.timing.first_token_at is None
            try:
                ev = await asyncio.wait_for(
                    anext(stream), timeout=max(0.05, FIRST_TEXT_LIMIT_S - waited) if silent else None
                )
            except StopAsyncIteration:
                break
            except asyncio.TimeoutError:
                state = "it was still thinking" if thinking else "it had not started to answer"
                print(f"anthropic: gave up after {FIRST_TEXT_LIMIT_S:.0f} s ({state})", file=sys.stderr, flush=True)
                raise ProviderError(
                    f"the model sent nothing to do in {FIRST_TEXT_LIMIT_S:.0f} s ({state}); say it again"
                ) from None
            waited = time.monotonic() - started
            if silent and waited >= noted + SLOW_NOTE_S:
                noted = waited - waited % SLOW_NOTE_S
                state = "thinking" if thinking else "no answer started"
                print(f"anthropic: {waited:.0f} s and nothing to do yet ({state})", file=sys.stderr, flush=True)
            kind = ev.get("type")
            if kind == "content_block_start" and "thinking" in str(ev.get("content_block", {}).get("type", "")):
                thinking = True
                self.timing.thought = True
            if kind == "content_block_delta":
                delta = ev.get("delta", {})
                text = delta.get("text") if delta.get("type") == "text_delta" else None
                if text:
                    self.timing.mark_token()
                    yield text
            elif kind == "message_start":
                usage = ev.get("message", {}).get("usage", {})
                cached = usage.get("cache_read_input_tokens") or 0
                written = usage.get("cache_creation_input_tokens") or 0
                self.timing.cached_tokens = cached
                if usage.get("input_tokens") is not None:
                    # All of the input, as before caching: the uncached part plus both cache parts.
                    self.timing.input_tokens = usage["input_tokens"] + cached + written
                else:
                    self.timing.input_tokens = None
            elif kind == "message_delta":
                self.timing.output_tokens = ev.get("usage", {}).get("output_tokens")
            elif kind == "error":
                raise ProviderError(f"Anthropic error: {ev.get('error', {}).get('type', 'unknown')}")
            elif kind == "message_stop":
                self.timing.mark_done()
                return
        raise ProviderError("Anthropic stream ended before message_stop")

    async def _without_effort_if_refused(self, events, headers, payload):
        """A model or gateway that does not take the effort setting answers
        HTTP 400 before any event: send the same request without it, and
        leave it off from then on. Anything else is passed through."""
        try:
            first = await anext(events)
        except StopAsyncIteration:
            return
        except ProviderError as exc:
            if "HTTP 400" not in str(exc):
                raise
            self.effort = ""
            _NO_EFFORT.add((self.base_url, self.model))
            self.timing = StreamTiming()
            plain = {k: v for k, v in payload.items() if k != "output_config"}
            async for ev in sse_json(
                f"{self.base_url}/messages", headers=headers, payload=plain, timing=self.timing, base_url=self.base_url
            ):
                yield ev
            return
        yield first
        async for ev in events:
            yield ev


def create(model: str, config) -> AnthropicProvider:
    return AnthropicProvider(
        model,
        config.api_key("anthropic"),
        config.base_url("anthropic"),
        effort=str(getattr(config, "anthropic_effort", "") or "").strip().lower(),
    )
