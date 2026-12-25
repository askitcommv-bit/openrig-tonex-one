"""How the probes set the pedal (FW v1.3.46+): SysEx only, like OpenRig (fw/param_sysex.h).

The pedal no longer takes CC 14..36 or Program Change 0..15 by itself (they do only what is mapped),
so a probe sets a parameter with SysEx 0x26 SET_PARAM and picks a preset with 0x27 SELECT_SLOT.
Parameter ids are the old CC numbers (14 gain ... 36 delay kill dry).

Since v1.3.46 the pedal runs its private commands (everything outside docs/sysex-protocol.md's
public profile) only for an editor session: a probe that sends one must open with PING (as OpenRig
does) or HELLO role 1, see claim_editor(). Without it the pedal answers ERROR 0x5F <cmd> 2.
"""

H = [0xF0, 0x7D, 0x4E, 0x32]
SET_PARAM, SELECT_SLOT, REPORT_PARAM, REPORT_SLOT = 0x26, 0x27, 0x5D, 0x5E
PING, HELLO, ERROR = 0x01, 0x28, 0x5F


def ping_msg():
    """Legacy PING: the pedal answers 0x41 and treats this USB session as the editor's."""
    return H + [PING, 0xF7]


def hello_msg(role, streams=0, name="probe"):
    """HELLO (protocol 1.0): role 0 controller, 1 editor; streams bit 0 tuner, 1 meters, 2 looper."""
    b = [ord(c) & 0x7F for c in name[:16]]
    return H + [HELLO, 1, 0, role & 1, streams & 7, len(b)] + b + [0xF7]


def claim_editor(out):
    """Opens an editor session (an rtmidi MidiOut) so private commands run. Call right after opening
    the port; the session lasts until the pedal is unplugged, reset or suspended."""
    out.send_message(ping_msg())


def set_param_msg(param, value):
    return H + [SET_PARAM, param & 0x7F, value & 0x7F, 0xF7]


def select_slot_msg(slot):
    return H + [SELECT_SLOT, slot & 0x7F, *([slot >> 7] if slot > 15 else []), 0xF7]


def set_param(out, param, value):
    """Sets pedal parameter `param` (an rtmidi MidiOut)."""
    out.send_message(set_param_msg(param, value))


def select_slot(out, slot):
    """Selects preset `slot`, 0-based; 16 and up need FW v1.4.0 (an rtmidi MidiOut)."""
    out.send_message(select_slot_msg(slot))
