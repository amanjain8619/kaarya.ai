"""Return in a chat app's message box asks first, whatever the task says.

Found by review (19 Dec 2026): with the local decider, "tell Rahul on
WhatsApp I am coming" scored 0.0 on `press return` into "Type a message", so
the message went out without asking ("send ..." and "reply ..." did ask).
"""

import asyncio

from kaarya.commands import parse_line
from kaarya.safety.gate import SafetyGate


def floor(line: str, title: str, role: str = "AXTextArea") -> str:
    return SafetyGate.floor(parse_line(line), "", [{"role": role, "title": title}])


def test_return_in_a_message_box_asks():
    for title in ("Type a message", "Type a new message", "Write a message...", "Message #general", "Message Rahul"):
        assert floor("press return", title), title
        assert floor("press control+return", title), title


def test_return_elsewhere_and_other_keys_do_not():
    assert floor("press return", "Message") == ""  # an email body: Return is a new line
    assert floor("press return", "Search") == ""
    assert floor("press return", "Address and search bar") == ""
    assert floor("press space", "Type a message") == ""
    assert floor("press tab", "Type a message") == ""


def test_the_gate_asks_for_it_with_the_local_decider():
    gate = SafetyGate(None, mode="enforce")
    v = asyncio.run(
        gate.assess(
            parse_line("press return"),
            None,
            "Task: tell Rahul on WhatsApp I am coming",
            targets=[{"role": "AXTextArea", "title": "Type a message"}],
        )
    )
    assert v.action == "confirm", v
