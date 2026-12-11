package fun.askit.openrig.midi;

import android.bluetooth.BluetoothDevice;
import android.content.Context;
import android.media.midi.MidiDevice;
import android.media.midi.MidiDeviceInfo;
import android.media.midi.MidiInputPort;
import android.media.midi.MidiManager;
import android.media.midi.MidiOutputPort;
import android.media.midi.MidiReceiver;
import android.os.Bundle;
import android.os.Handler;
import android.os.HandlerThread;

import java.io.IOException;
import java.util.ArrayList;
import java.util.HashMap;
import java.util.List;
import java.util.Map;
import java.util.concurrent.CountDownLatch;
import java.util.concurrent.TimeUnit;

/**
 * Android's MIDI API for OpenRig's Rust MIDI port layer ({@code openrig-midi}, {@code src/android.rs}).
 *
 * <p>Generic: it knows nothing about any device. Rust calls it through JNI from worker threads,
 * never the UI thread: {@link #openReceive} and {@link #openSend} wait up to {@link #OPEN_TIMEOUT_MS}
 * for the system to open the device. Incoming bytes go to Rust as they arrive
 * ({@link #nativeBytes}, on a system binder thread); Rust puts SysEx split across deliveries back
 * together.
 *
 * <p>Ports are named the way the rest of OpenRig sees them: "receive" ports are the device's
 * output ports (we receive from them), "send" ports its input ports.
 */
public final class OpenRigMidi {
    /** Registered by Rust (RegisterNatives) before anything here runs. */
    static native void nativeBytes(long sink, byte[] data, int offset, int count);

    private static final long OPEN_TIMEOUT_MS = 4000;

    private static HandlerThread thread;
    private static Handler handler;

    /** One open {@link MidiDevice} per device id, shared by its receive and send ports. */
    private static final Map<Integer, Shared> devices = new HashMap<>();

    private static final class Shared {
        final MidiDevice device;
        int users;

        Shared(MidiDevice device) {
            this.device = device;
        }
    }

    private final int deviceId;
    private MidiOutputPort receivePort;
    private MidiReceiver receiver;
    private MidiInputPort sendPort;

    private OpenRigMidi(int deviceId) {
        this.deviceId = deviceId;
    }

    static synchronized Handler handler() {
        if (handler == null) {
            thread = new HandlerThread("openrig-midi-java");
            thread.start();
            handler = new Handler(thread.getLooper());
        }
        return handler;
    }

    static MidiManager manager(Context ctx) {
        return (MidiManager) ctx.getSystemService(Context.MIDI_SERVICE);
    }

    @SuppressWarnings("deprecation")
    static MidiDeviceInfo[] infos(MidiManager m) {
        // getDevices() is deprecated from API 33 for getDevicesForTransport(), which also lists
        // only MIDI 1.0 byte-stream devices; both give the same list for USB MIDI 1.0 devices.
        return m.getDevices();
    }

    private static String deviceName(MidiDeviceInfo info) {
        Bundle p = info.getProperties();
        String name = p.getString(MidiDeviceInfo.PROPERTY_NAME);
        if (name == null || name.isEmpty()) name = p.getString(MidiDeviceInfo.PROPERTY_PRODUCT);
        if (name == null || name.isEmpty()) name = "MIDI device " + info.getId();
        return name;
    }

    @SuppressWarnings("deprecation")
    private static BluetoothDevice bluetoothDevice(MidiDeviceInfo info) {
        if (info.getType() != MidiDeviceInfo.TYPE_BLUETOOTH) return null;
        Bundle p = info.getProperties();
        if (p == null) return null;
        return p.getParcelable(MidiDeviceInfo.PROPERTY_BLUETOOTH_DEVICE);
    }

    /**
     * Every port of one direction present now, one {@code "key\tname"} line each. The key is
     * {@code "<device id>:<port number>"}; the device id changes on a replug, like a midir port id.
     */
    public static String[] ports(Context ctx, boolean receive) {
        MidiManager m = manager(ctx);
        if (m == null) return new String[0];
        int wanted = receive ? MidiDeviceInfo.PortInfo.TYPE_OUTPUT : MidiDeviceInfo.PortInfo.TYPE_INPUT;
        List<String> out = new ArrayList<>();
        for (MidiDeviceInfo info : infos(m)) {
            BluetoothDevice btDev = bluetoothDevice(info);
            if (btDev != null && !OpenRigBluetooth.isGattConnected(ctx, btDev)) continue;
            String dev = deviceName(info);
            int count = receive ? info.getOutputPortCount() : info.getInputPortCount();
            for (MidiDeviceInfo.PortInfo p : info.getPorts()) {
                if (p.getType() != wanted) continue;
                String pn = p.getName();
                String name = count <= 1 ? dev : dev + " " + ((pn == null || pn.isEmpty()) ? ("port " + (p.getPortNumber() + 1)) : pn);
                out.add(info.getId() + ":" + p.getPortNumber() + "\t" + name.replace('\t', ' '));
            }
        }
        return out.toArray(new String[0]);
    }

    private static synchronized MidiDevice acquire(Context ctx, int id) throws InterruptedException {
        Shared s = devices.get(id);
        if (s != null) {
            s.users++;
            return s.device;
        }
        MidiManager m = manager(ctx);
        if (m == null) return null;
        MidiDeviceInfo found = null;
        for (MidiDeviceInfo info : infos(m)) {
            if (info.getId() == id) found = info;
        }
        if (found == null) return null;
        final CountDownLatch done = new CountDownLatch(1);
        final MidiDevice[] got = new MidiDevice[1];
        final boolean[] late = new boolean[1];
        m.openDevice(found, d -> {
            synchronized (got) {
                if (late[0]) {
                    // Opened after we gave up: nobody will use it.
                    if (d != null) try { d.close(); } catch (IOException ignored) { }
                    return;
                }
                got[0] = d;
            }
            done.countDown();
        }, handler());
        boolean opened = done.await(OPEN_TIMEOUT_MS, TimeUnit.MILLISECONDS);
        synchronized (got) {
            if (!opened) {
                late[0] = true;
                return null;
            }
        }
        if (got[0] == null) return null;
        Shared fresh = new Shared(got[0]);
        fresh.users = 1;
        devices.put(id, fresh);
        return fresh.device;
    }

    /**
     * Shares a device opened elsewhere (a Bluetooth MIDI device, {@link OpenRigBluetooth}): its
     * ports then open through {@link #openReceive} / {@link #openSend} like any other. The caller
     * holds one use and gives it back with {@link #release}.
     */
    static synchronized void hold(MidiDevice device) {
        int id = device.getInfo().getId();
        Shared s = devices.get(id);
        if (s == null) {
            s = new Shared(device);
            devices.put(id, s);
        }
        s.users++;
    }

    static synchronized void release(int id) {
        Shared s = devices.get(id);
        if (s == null) return;
        if (--s.users > 0) return;
        devices.remove(id);
        try { s.device.close(); } catch (IOException ignored) { }
    }

    /** Opens receive port {@code port} of device {@code deviceId}; its bytes go to Rust sink {@code sink}. {@code null} if it can't. */
    public static OpenRigMidi openReceive(Context ctx, int deviceId, int port, final long sink) throws InterruptedException {
        MidiDevice d = acquire(ctx, deviceId);
        if (d == null) return null;
        MidiOutputPort p = d.openOutputPort(port);
        if (p == null) {
            release(deviceId);
            return null;
        }
        OpenRigMidi link = new OpenRigMidi(deviceId);
        link.receivePort = p;
        link.receiver = new MidiReceiver() {
            @Override
            public void onSend(byte[] msg, int offset, int count, long timestamp) {
                nativeBytes(sink, msg, offset, count);
            }
        };
        p.connect(link.receiver);
        return link;
    }

    /** Opens send port {@code port} of device {@code deviceId}. {@code null} if it can't (it may be open elsewhere). */
    public static OpenRigMidi openSend(Context ctx, int deviceId, int port) throws InterruptedException {
        MidiDevice d = acquire(ctx, deviceId);
        if (d == null) return null;
        MidiInputPort p = d.openInputPort(port);
        if (p == null) {
            release(deviceId);
            return null;
        }
        OpenRigMidi link = new OpenRigMidi(deviceId);
        link.sendPort = p;
        return link;
    }

    /**
     * Sends {@code data} whole. Android cuts it into packets of the port's largest message size;
     * the bytes arrive in order. {@code false} once the port is gone.
     */
    public boolean send(byte[] data) {
        MidiInputPort p = sendPort;
        if (p == null) return false;
        try {
            p.send(data, 0, data.length);
            return true;
        } catch (IOException | IllegalStateException e) {
            return false;
        }
    }

    /** Closes the port; no bytes reach Rust after this returns. */
    public void close() {
        if (receivePort != null) {
            if (receiver != null) receivePort.disconnect(receiver);
            try { receivePort.close(); } catch (IOException ignored) { }
            receivePort = null;
        }
        if (sendPort != null) {
            try { sendPort.close(); } catch (IOException ignored) { }
            sendPort = null;
        }
        release(deviceId);
    }
}
