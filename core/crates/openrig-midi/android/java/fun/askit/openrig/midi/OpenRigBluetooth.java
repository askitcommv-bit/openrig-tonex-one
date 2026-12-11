package fun.askit.openrig.midi;

import android.Manifest;
import android.app.Activity;
import android.bluetooth.BluetoothAdapter;
import android.bluetooth.BluetoothDevice;
import android.bluetooth.BluetoothManager;
import android.bluetooth.le.BluetoothLeScanner;
import android.bluetooth.le.ScanCallback;
import android.bluetooth.le.ScanFilter;
import android.bluetooth.le.ScanResult;
import android.bluetooth.le.ScanSettings;
import android.content.ActivityNotFoundException;
import android.content.Context;
import android.content.Intent;
import android.content.pm.PackageManager;
import android.media.midi.MidiDevice;
import android.media.midi.MidiDeviceInfo;
import android.media.midi.MidiManager;
import android.os.Build;
import android.os.Handler;
import android.os.HandlerThread;
import android.os.ParcelUuid;
import android.os.SystemClock;

import java.io.IOException;
import java.util.ArrayList;
import java.util.Collections;
import java.util.LinkedHashMap;
import java.util.List;
import java.util.Map;
import java.util.UUID;

/**
 * Bluetooth LE MIDI controllers for OpenRig's Rust MIDI port layer ({@code openrig-midi},
 * {@code src/android.rs}, module {@code bluetooth}).
 *
 * <p>Android lists a Bluetooth MIDI device only once an app opens it
 * ({@link MidiManager#openBluetoothDevice}); pairing it in the system settings isn't enough. So:
 * scan for devices advertising the BLE MIDI service, {@link #connect} one by address, and while
 * the connection stands the device is on Android's MIDI list like a USB one: its ports open
 * through {@link OpenRigMidi} (they share the open device). Generic: nothing device-specific.
 *
 * <p>Everything here is non-blocking; results are polled ({@link #found}, {@link #links}).
 */
public final class OpenRigBluetooth {
    /** The BLE MIDI service (MIDI over Bluetooth LE specification). */
    static final UUID MIDI_SERVICE = UUID.fromString("03B80E5A-EDE8-4B33-A751-6CE34EC4C700");

    private static final class Found {
        String name;
        int rssi;
        long seen;
    }

    private static final class Link {
        final String address;
        String name;
        MidiDevice device;
        int deviceId = -1;
        /** connecting | connected | failed. "lost" is worked out when listed. */
        String state = "connecting";
        boolean cancelled;
        final long since = SystemClock.elapsedRealtime();

        Link(String address, String name) {
            this.address = address;
            this.name = name;
        }
    }

    private static final Map<String, Found> found = new LinkedHashMap<>();
    private static final Map<String, Link> links = new LinkedHashMap<>();
    private static BluetoothLeScanner scanner;
    private static ScanCallback scanCallback;
    private static long scanUntil;
    private static String scanError = "";

    private static Handler handler;

    private OpenRigBluetooth() {
    }

    /**
     * Bluetooth callbacks run here, not on {@link OpenRigMidi#handler}: {@link #opened} takes
     * OpenRigMidi's lock, which a port open holds while it waits on that thread.
     */
    private static synchronized Handler handler() {
        if (handler == null) {
            HandlerThread t = new HandlerThread("openrig-midi-bluetooth");
            t.start();
            handler = new Handler(t.getLooper());
        }
        return handler;
    }

    private static BluetoothAdapter adapter(Context ctx) {
        BluetoothManager m = (BluetoothManager) ctx.getSystemService(Context.BLUETOOTH_SERVICE);
        return m == null ? null : m.getAdapter();
    }

    /** Runtime permissions still to grant: "Nearby devices" on Android 12+, location before. */
    public static String[] missingPermissions(Context ctx) {
        List<String> need = new ArrayList<>();
        String[] wanted = Build.VERSION.SDK_INT >= 31
                ? new String[] {Manifest.permission.BLUETOOTH_SCAN, Manifest.permission.BLUETOOTH_CONNECT}
                : new String[] {Manifest.permission.ACCESS_FINE_LOCATION};
        for (String p : wanted) {
            if (ctx.checkSelfPermission(p) != PackageManager.PERMISSION_GRANTED) need.add(p);
        }
        return need.toArray(new String[0]);
    }

    /** Shows Android's permission prompt for {@link #missingPermissions}. {@code false} if {@code ctx} isn't an activity. */
    public static boolean requestPermissions(Context ctx) {
        if (!(ctx instanceof Activity)) return false;
        final Activity a = (Activity) ctx;
        final String[] need = missingPermissions(ctx);
        if (need.length == 0) return true;
        a.runOnUiThread(() -> a.requestPermissions(need, 0x0B1E));
        return true;
    }

    /** Shows Android's "turn Bluetooth on?" prompt. {@code false} if {@code ctx} isn't an activity. */
    public static boolean requestEnable(Context ctx) {
        if (!(ctx instanceof Activity)) return false;
        final Activity a = (Activity) ctx;
        a.runOnUiThread(() -> {
            try {
                a.startActivity(new Intent(BluetoothAdapter.ACTION_REQUEST_ENABLE));
            } catch (SecurityException | ActivityNotFoundException ignored) {
            }
        });
        return true;
    }

    /** 0 = no Bluetooth LE, 1 = Bluetooth off, 2 = on. */
    public static int adapterState(Context ctx) {
        if (!ctx.getPackageManager().hasSystemFeature(PackageManager.FEATURE_BLUETOOTH_LE)) return 0;
        BluetoothAdapter a = adapter(ctx);
        if (a == null) return 0;
        return a.isEnabled() ? 2 : 1;
    }

    /** Scans for BLE MIDI devices for {@code ms} (results build up in {@link #found}). {@code false} with {@link #scanError} set if it can't. */
    public static synchronized boolean startScan(Context ctx, int ms) {
        scanError = "";
        BluetoothAdapter a = adapter(ctx);
        if (a == null || !a.isEnabled()) {
            scanError = "Bluetooth is off";
            return false;
        }
        if (missingPermissions(ctx).length > 0) {
            scanError = "permission missing";
            return false;
        }
        stopScan();
        scanner = a.getBluetoothLeScanner();
        if (scanner == null) {
            scanError = "no Bluetooth LE scanner";
            return false;
        }
        scanCallback = new ScanCallback() {
            @Override
            public void onScanResult(int type, ScanResult r) {
                note(r);
            }

            @Override
            public void onBatchScanResults(List<ScanResult> results) {
                for (ScanResult r : results) note(r);
            }

            @Override
            public void onScanFailed(int errorCode) {
                synchronized (OpenRigBluetooth.class) {
                    scanError = "scan failed (" + errorCode + ")";
                    scanUntil = 0;
                }
            }
        };
        List<ScanFilter> filters = Collections.singletonList(new ScanFilter.Builder().setServiceUuid(new ParcelUuid(MIDI_SERVICE)).build());
        ScanSettings settings = new ScanSettings.Builder().setScanMode(ScanSettings.SCAN_MODE_LOW_LATENCY).build();
        try {
            scanner.startScan(filters, settings, scanCallback);
        } catch (SecurityException e) {
            scanError = "permission missing";
            return false;
        }
        scanUntil = SystemClock.elapsedRealtime() + ms;
        handler().postDelayed(OpenRigBluetooth::stopIfDue, ms + 50L);
        return true;
    }

    private static synchronized void stopIfDue() {
        if (scanUntil != 0 && SystemClock.elapsedRealtime() >= scanUntil) stopScan();
    }

    public static synchronized void stopScan() {
        if (scanner != null && scanCallback != null) {
            try {
                scanner.stopScan(scanCallback);
            } catch (SecurityException | IllegalStateException ignored) {
            }
        }
        scanCallback = null;
        scanUntil = 0;
    }

    public static synchronized boolean scanning() {
        return scanCallback != null && SystemClock.elapsedRealtime() < scanUntil;
    }

    public static synchronized String scanError() {
        return scanError;
    }

    private static synchronized void note(ScanResult r) {
        BluetoothDevice d = r.getDevice();
        String name = null;
        if (r.getScanRecord() != null) name = r.getScanRecord().getDeviceName();
        if (name == null || name.isEmpty()) {
            try {
                name = d.getName();
            } catch (SecurityException ignored) {
            }
        }
        Found f = found.get(d.getAddress());
        if (f == null) {
            f = new Found();
            found.put(d.getAddress(), f);
        }
        if (name != null && !name.isEmpty()) f.name = name;
        f.rssi = r.getRssi();
        f.seen = SystemClock.elapsedRealtime();
    }

    /** Devices seen while scanning, one {@code "address\tname\trssi\tms since seen"} line each. */
    public static synchronized String[] found() {
        long now = SystemClock.elapsedRealtime();
        List<String> out = new ArrayList<>();
        for (Map.Entry<String, Found> e : found.entrySet()) {
            Found f = e.getValue();
            String name = f.name == null ? "" : f.name.replace('\t', ' ');
            out.add(e.getKey() + "\t" + name + "\t" + f.rssi + "\t" + (now - f.seen));
        }
        return out.toArray(new String[0]);
    }

    /**
     * Starts connecting to the device at {@code address} (it needn't have been scanned this run:
     * a remembered address reconnects when the device is in range and advertising). {@code false}
     * if it can't start (Bluetooth off, permission missing, bad address).
     */
    public static synchronized boolean connect(Context ctx, String address, String name) {
        Link existing = links.get(address);
        if (existing != null && !existing.cancelled && !"failed".equals(existing.state) && !lost(ctx, existing)) return true;
        if (existing != null) drop(existing);
        BluetoothAdapter a = adapter(ctx);
        MidiManager m = OpenRigMidi.manager(ctx);
        if (a == null || !a.isEnabled() || m == null || missingPermissions(ctx).length > 0) return false;
        if (!BluetoothAdapter.checkBluetoothAddress(address)) return false;
        BluetoothDevice device = a.getRemoteDevice(address);
        Found f = found.get(address);
        final Link link = new Link(address, name != null && !name.isEmpty() ? name : (f != null && f.name != null ? f.name : address));
        links.put(address, link);
        try {
            m.openBluetoothDevice(device, d -> opened(link, d), handler());
        } catch (SecurityException e) {
            links.remove(address);
            return false;
        }
        return true;
    }

    private static synchronized void opened(Link link, MidiDevice d) {
        if (link.cancelled || links.get(link.address) != link) {
            if (d != null) try { d.close(); } catch (IOException ignored) { }
            return;
        }
        if (d == null) {
            link.state = "failed";
            return;
        }
        link.device = d;
        link.deviceId = d.getInfo().getId();
        String n = d.getInfo().getProperties().getString(MidiDeviceInfo.PROPERTY_NAME);
        if (n != null && !n.isEmpty()) link.name = n;
        OpenRigMidi.hold(d);
        link.state = "connected";
    }

    /** A connected device Android no longer lists: out of range, switched off. */
    private static boolean lost(Context ctx, Link link) {
        if (!"connected".equals(link.state)) return false;
        MidiManager m = OpenRigMidi.manager(ctx);
        if (m == null) return true;
        for (MidiDeviceInfo info : OpenRigMidi.infos(m)) {
            if (info.getId() == link.deviceId) return false;
        }
        return true;
    }

    private static void drop(Link link) {
        link.cancelled = true;
        links.remove(link.address);
        if (link.device != null) {
            OpenRigMidi.release(link.deviceId);
            link.device = null;
        }
    }

    /** Ends the connection to {@code address} (ports opened on it stop delivering). */
    public static synchronized void disconnect(String address) {
        Link link = links.get(address);
        if (link != null) drop(link);
    }

    /**
     * Every connection this app made, one {@code "address\tname\tstate\tdevice id\tms since started"}
     * line each; state is connecting, connected, lost or failed. A connected device's MIDI ports
     * are listed under that device id ({@code "<id>:<port>"} keys).
     */
    public static synchronized String[] links(Context ctx) {
        long now = SystemClock.elapsedRealtime();
        List<String> out = new ArrayList<>();
        for (Link l : links.values()) {
            String state = lost(ctx, l) ? "lost" : l.state;
            out.add(l.address + "\t" + l.name.replace('\t', ' ') + "\t" + state + "\t" + l.deviceId + "\t" + (now - l.since));
        }
        return out.toArray(new String[0]);
    }
}
