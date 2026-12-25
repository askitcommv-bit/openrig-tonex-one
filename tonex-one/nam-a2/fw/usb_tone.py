"""A tone into the pedal over USB and its answer recorded, for the probes that listen for clicks.

A busy computer lets the audio stream slip now and then, which sounds like the very click a probe looks for.
`UsbTone.slips` counts those: a take with any says nothing about the pedal and has to be done again.

Anything else the computer plays goes into the pedal too and is in the recording: keep it quiet meanwhile.
"""

import sys
import threading
import time

import numpy as np
import sounddevice as sd

from click_probe import RATE, find_device

LATENCY = 0.2  # s. Shared mode and a long buffer: exclusive playback left spikes all through a take (Dec 2026)
CHORD = (98.0, 146.8, 196.0, 246.9, 293.7)


def sines(amp, freqs):
    """Sample numbers -> a chord of `freqs`, `amp` at its loudest."""
    w = [2 * np.pi * f / RATE for f in freqs]
    return lambda k: amp * sum(np.sin(wi * k) for wi in w) / len(w)


def stereo(left, right):
    """Two signals -> one that plays `left` on the left and `right` on the right."""
    return lambda k: np.stack([left(k), right(k)], axis=1)


def hole_ms(x):
    """The digital silence that cuts straight into the sound; what is turned down fades into it."""
    zero = np.flatnonzero(x == 0.0)
    if not len(zero):
        return 0.0
    loud = 0.05 * np.max(np.abs(x))
    runs = [r for r in np.split(zero, np.flatnonzero(np.diff(zero) > 1) + 1) if len(r) >= 24 and r[0] > 0 and r[-1] + 1 < len(x)]
    return sum(len(r) for r in runs if max(abs(x[r[0] - 1]), abs(x[r[-1] + 1])) > loud) * 1000.0 / RATE


def go_first():
    """This program before the others on a busy computer."""
    if sys.platform == "win32":
        import ctypes
        k = ctypes.windll.kernel32
        k.GetCurrentProcess.restype = ctypes.c_void_p
        k.SetPriorityClass(ctypes.c_void_p(k.GetCurrentProcess()), 0x80)  # HIGH_PRIORITY_CLASS


class UsbTone:
    """with UsbTone(sines(0.15, CHORD)) as tone: tone.clear() ... x = tone.sound()"""

    def __init__(self, signal):
        self._signal, self._pos = signal, 0
        self._lock, self._rec, self._late = threading.Lock(), [], 0
        self._last = {}
        go_first()
        kw = dict(samplerate=RATE, channels=2, dtype="float32", latency=LATENCY)
        self._out = sd.OutputStream(device=find_device("output"), callback=self._play, **kw)
        self._in = sd.InputStream(device=find_device("input"), callback=self._record, **kw)

    def __enter__(self):
        self._out.start()
        self._in.start()
        end = time.time() + 5.0
        while time.time() < end:  # digital silence has no clicks either: it must not pass for a good result
            time.sleep(0.25)
            if self.seconds and np.any(self.sound()):
                return self
        self.__exit__()
        raise SystemExit("the pedal sends digital silence: is its USB audio in use, or its volume at 0?")

    def __exit__(self, *_):
        for s in (self._out, self._in):
            s.stop()
            s.close()

    def _on_time(self, who, status):
        now = time.perf_counter()
        if status or now - self._last.get(who, now) > 0.75 * LATENCY:
            self._late += 1
        self._last[who] = now

    def _play(self, o, n, _t, status):
        self._on_time("out", status)
        s = self._signal(np.arange(self._pos, self._pos + n)).astype(np.float32)
        o[:] = s if s.ndim == 2 else s[:, None]
        self._pos += n

    def _record(self, i, _n, _t, status):
        with self._lock:
            self._on_time("in", status)
            self._rec.append(i.copy())

    @property
    def lag(self):
        """How much later than it happened a sound is in the recording, at most (s)."""
        return self._in.latency

    @property
    def seconds(self):
        """Recorded since clear()."""
        with self._lock:
            return sum(len(r) for r in self._rec) / RATE

    def clear(self):
        with self._lock:
            self._rec.clear()
            self._late = 0

    def sound(self):
        """What came back since clear(): [samples, 2]."""
        with self._lock:
            return np.concatenate(self._rec).astype(np.float64)

    @property
    def slips(self):
        """How often the computer let the stream slip since clear()."""
        x = self.sound()
        return self._late + (hole_ms(x[:, 0]) > 0.0)
