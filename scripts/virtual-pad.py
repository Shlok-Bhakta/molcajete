#!/usr/bin/env python3
"""A virtual Xbox 360 pad, for driving the TV session from a script.

Start the pad once; it stays plugged in until stopped, so Steam and the home
screen see one steady controller rather than one per press:

    virtual-pad.py serve &            # plugs in the pad
    virtual-pad.py press a            # tap A
    virtual-pad.py hold home 0.2      # hold the guide button 0.2 s
    virtual-pad.py combo select start # hold both, then let go
    virtual-pad.py tilt left 0.5      # left stick to the left for 0.5 s
    virtual-pad.py tilt left 0.5 0.4  # ...pushed 40% of the way
    virtual-pad.py rtilt down 1       # right stick down for 1 s (scrolls the browser)
    virtual-pad.py stop
    virtual-pad.py grabs              # which pads some program holds (EVIOCGRAB)

Buttons: a b x y lb rb lt rt select start home ls rs up down left right.
Needs python-evdev and write access to /dev/uinput:
    nix shell nixpkgs#python3Packages.evdev -c python3 virtual-pad.py serve
"""

import os
import sys
import threading
import time

FIFO = os.path.join(os.environ.get("XDG_RUNTIME_DIR", "/tmp"), "virtual-pad")

# Linux names for the Xbox 360 pad's buttons, as the xpad driver sends them.
# X is BTN_NORTH (307) and Y is BTN_WEST (308) on these pads.
BUTTONS = {
    "a": 304, "b": 305, "x": 307, "y": 308,
    "lb": 310, "rb": 311, "select": 314, "start": 315, "home": 316,
    "ls": 317, "rs": 318,
}
# The d-pad is a hat on this pad, and the triggers are axes.
HAT = {"left": (16, -1), "right": (16, 1), "up": (17, -1), "down": (17, 1)}
TRIGGERS = {"lt": 2, "rt": 5}
STICK = {"left": (0, -32767), "right": (0, 32767), "up": (1, -32767), "down": (1, 32767)}
# The right stick's axes are ABS_RX (3) and ABS_RY (4).
RIGHT_STICK = {name: (code + 3, value) for name, (code, value) in STICK.items()}


def serve():
    from evdev import AbsInfo, UInput, ecodes as e

    stick = AbsInfo(value=0, min=-32768, max=32767, fuzz=16, flat=128, resolution=0)
    trigger = AbsInfo(value=0, min=0, max=255, fuzz=0, flat=0, resolution=0)
    hat = AbsInfo(value=0, min=-1, max=1, fuzz=0, flat=0, resolution=0)
    caps = {
        e.EV_KEY: list(BUTTONS.values()),
        e.EV_ABS: [
            (e.ABS_X, stick), (e.ABS_Y, stick), (e.ABS_RX, stick), (e.ABS_RY, stick),
            (e.ABS_Z, trigger), (e.ABS_RZ, trigger),
            (e.ABS_HAT0X, hat), (e.ABS_HAT0Y, hat),
        ],
        e.EV_FF: [e.FF_RUMBLE],
    }
    pad = UInput(caps, name="Microsoft X-Box 360 pad", vendor=0x045E, product=0x028E, version=0x110, bustype=e.BUS_USB)
    if not os.path.exists(FIFO):
        os.mkfifo(FIFO)
    print(f"virtual pad at {pad.device.path}, commands on {FIFO}", flush=True)

    # A pad with rumble has to answer when a program uploads an effect, as a
    # real one's driver does. Unanswered, the program's upload waits 30
    # seconds: gilrs uploads one as it opens each pad, on the home screen's
    # controller thread, so every start of the home screen and every pad
    # plugged in would leave the controllers dead for half a minute.
    def answer_rumble():
        for event in pad.read_loop():
            if event.type != e.EV_UINPUT:
                continue
            if event.code == e.UI_FF_UPLOAD:
                upload = pad.begin_upload(event.value)
                upload.retval = 0
                pad.end_upload(upload)
            elif event.code == e.UI_FF_ERASE:
                erase = pad.begin_erase(event.value)
                erase.retval = 0
                pad.end_erase(erase)

    threading.Thread(target=answer_rumble, daemon=True).start()

    def key(code, down):
        pad.write(e.EV_KEY, code, int(down))

    def axis(code, value):
        pad.write(e.EV_ABS, code, value)

    def push(name, down, value=None):
        if name in BUTTONS:
            key(BUTTONS[name], down)
        elif name in HAT:
            code, v = HAT[name]
            axis(code, v if down else 0)
        elif name in TRIGGERS:
            axis(TRIGGERS[name], 255 if down else 0)
        else:
            raise ValueError(name)

    try:
        while True:
            with open(FIFO) as commands:
                for line in commands:
                    words = line.split()
                    if not words:
                        continue
                    try:
                        verb, args = words[0], words[1:]
                        if verb == "stop":
                            return
                        if verb == "press":
                            names, seconds = args, 0.08
                        elif verb == "hold":
                            names, seconds = args[:-1], float(args[-1])
                        elif verb == "combo":
                            names, seconds = args, 0.25
                        elif verb in ("tilt", "rtilt"):
                            code, value = (STICK if verb == "tilt" else RIGHT_STICK)[args[0]]
                            if len(args) > 2:
                                value = int(value * float(args[2]))
                            axis(code, value)
                            pad.syn()
                            time.sleep(float(args[1]) if len(args) > 1 else 0.3)
                            axis(code, 0)
                            pad.syn()
                            continue
                        else:
                            print(f"unknown: {line.strip()}", flush=True)
                            continue
                        for name in names:
                            push(name, True)
                            pad.syn()
                            time.sleep(0.03)
                        time.sleep(seconds)
                        for name in reversed(names):
                            push(name, False)
                            pad.syn()
                            time.sleep(0.03)
                    except (ValueError, KeyError, IndexError) as error:
                        print(f"bad command {line.strip()!r}: {error}", flush=True)
    finally:
        pad.close()
        os.unlink(FIFO)


def grabs():
    import evdev

    for path in evdev.list_devices():
        device = evdev.InputDevice(path)
        if evdev.ecodes.BTN_SOUTH not in device.capabilities().get(evdev.ecodes.EV_KEY, []):
            continue
        try:
            device.grab()
            device.ungrab()
            state = "free"
        except OSError:
            state = "grabbed"
        print(path, device.name, state)


def main():
    if len(sys.argv) < 2:
        sys.exit(__doc__)
    if sys.argv[1] == "serve":
        return serve()
    if sys.argv[1] == "grabs":
        return grabs()
    if not os.path.exists(FIFO):
        sys.exit("no pad: start `virtual-pad.py serve` first")
    with open(FIFO, "w") as commands:
        commands.write(" ".join(sys.argv[1:]) + "\n")
    # Return once the press is over, so scripts can wait between presses.
    verb, args = sys.argv[1], sys.argv[2:]
    time.sleep({"hold": float(args[-1]) if verb == "hold" and args else 0, "tilt": float(args[1]) if verb in ("tilt", "rtilt") and len(args) > 1 else 0.3}.get("tilt" if verb == "rtilt" else verb, 0.25) + 0.1)


if __name__ == "__main__":
    main()
