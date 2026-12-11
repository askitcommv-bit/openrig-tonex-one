package fun.askit.openrig.midi;

import android.Manifest;
import android.app.Activity;
import android.bluetooth.BluetoothAdapter;
import android.bluetooth.BluetoothDevice;
import android.bluetooth.BluetoothGatt;
import android.bluetooth.BluetoothGattCallback;
import android.bluetooth.BluetoothManager;
import android.bluetooth.BluetoothProfile;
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
    /** How often to sample live BLE RSSI for connected controllers. */
    private static final long RSSI_POLL_MS = 2_000L;

    private static final class Found {
        BluetoothDevice device;
        String name;
        int rssi;
        long seen;
    }

    private static final class Link {
        final String address;
        final BluetoothDevice btDevice;
        final Context appCtx;
        String name;
        MidiDevice device;
        int deviceId = -1;
        /** connecting | connected | lost | failed. */
        String state = "connecting";
        boolean cancelled;
        boolean stale;
        BluetoothGatt rssiGatt;
        boolean rssiConnected;
        /** Last live BLE RSSI in dBm (0 = unknown). */
        int rssi;
        final long since = SystemClock.elapsedRealtime();

        Link(Context appCtx, String address, BluetoothDevice btDevice, String name, int initialRssi) {
            this.appCtx = appCtx;
            this.address = address;
            this.btDevice = btDevice;
            this.name = name;
            this.rssi = initialRssi;
        }
    }

    private static final Map<String, Found> found = new LinkedHashMap<>();
    private static final Map<String, Link> links = new LinkedHashMap<>();
    private static BluetoothLeScanner scanner;
    private static ScanCallback scanCallback;
    private static long scanUntil;
    private static String scanError = "";

    private static Handler handler;
    private static final Runnable rssiPollTask = OpenRigBluetooth::pollRssi;
    private static boolean rssiPollScheduled;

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
        found.clear();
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
        long now = SystemClock.elapsedRealtime();
        String addr = d.getAddress();
        if (name != null && !name.isEmpty()) {
            // Prune stale advertisements of the same device under an older rotated BLE address.
            final String devName = name;
            found.entrySet().removeIf(e ->
                !e.getKey().equals(addr)
                    && devName.equals(e.getValue().name)
                    && (now - e.getValue().seen) > 5_000L
            );
        }
        Found f = found.get(addr);
        if (f == null) {
            f = new Found();
            found.put(addr, f);
        }
        f.device = d;
        if (name != null && !name.isEmpty()) f.name = name;
        f.rssi = r.getRssi();
        f.seen = now;
    }

    /** Devices seen while scanning, one {@code "address\tname\trssi\tms since seen"} line each. */
    public static synchronized String[] found() {
        long now = SystemClock.elapsedRealtime();
        found.entrySet().removeIf(e -> (now - e.getValue().seen) > 30_000L);
        List<String> out = new ArrayList<>();
        for (Map.Entry<String, Found> e : found.entrySet()) {
            Found f = e.getValue();
            String name = f.name == null ? "" : f.name.replace('\t', ' ');
            out.add(e.getKey() + "\t" + name + "\t" + f.rssi + "\t" + (now - f.seen));
        }
        return out.toArray(new String[0]);
    }

    /** True only when the OS BLE GATT link to {@code device} is actually connected. */
    static boolean isGattConnected(Context ctx, BluetoothDevice device) {
        if (device == null) return false;
        BluetoothManager bm = (BluetoothManager) ctx.getSystemService(Context.BLUETOOTH_SERVICE);
        if (bm == null) return false;
        try {
            return bm.getConnectionState(device, BluetoothProfile.GATT) == BluetoothProfile.STATE_CONNECTED
                || bm.getConnectionState(device, BluetoothProfile.GATT_SERVER) == BluetoothProfile.STATE_CONNECTED;
        } catch (SecurityException e) {
            return false;
        }
    }

    /**
     * Starts connecting to the device at {@code address} (it needn't have been scanned this run:
     * a remembered address reconnects when the device is in range and advertising). {@code false}
     * if it can't start (Bluetooth off, permission missing, bad address).
     */
    public static synchronized boolean connect(Context ctx, String address, String name) {
        Link existing = links.get(address);
        if (existing != null && !existing.cancelled
                && !"failed".equals(existing.state) && !"lost".equals(existing.state)
                && !lost(ctx, existing)) return true;
        if (existing != null) drop(existing);
        BluetoothAdapter a = adapter(ctx);
        MidiManager m = OpenRigMidi.manager(ctx);
        if (a == null || !a.isEnabled() || m == null || missingPermissions(ctx).length > 0) return false;
        if (!BluetoothAdapter.checkBluetoothAddress(address)) return false;
        Found f = found.get(address);
        BluetoothDevice device = (f != null && f.device != null) ? f.device : a.getRemoteDevice(address);
        final Context appCtx = ctx.getApplicationContext();
        final Link link = new Link(
                appCtx,
                address,
                device,
                name != null && !name.isEmpty() ? name : (f != null && f.name != null ? f.name : address),
                f != null ? f.rssi : 0);
        links.put(address, link);
        try {
            m.openBluetoothDevice(device, d -> opened(appCtx, link, d), handler());
        } catch (SecurityException e) {
            links.remove(address);
            return false;
        }
        return true;
    }

    private static synchronized void opened(Context ctx, Link link, MidiDevice d) {
        if (link.cancelled || links.get(link.address) != link) {
            if (d != null) try { d.close(); } catch (IOException ignored) { }
            return;
        }
        if (d == null) {
            link.state = "failed";
            return;
        }
        MidiDeviceInfo info = d.getInfo();
        if (info == null) {
            try { d.close(); } catch (IOException ignored) { }
            link.state = "failed";
            return;
        }
        link.device = d;
        link.deviceId = info.getId();
        android.os.Bundle props = info.getProperties();
        String n = props != null ? props.getString(MidiDeviceInfo.PROPERTY_NAME) : null;
        if (n != null && !n.isEmpty()) link.name = n;
        OpenRigMidi.hold(d);
        // Android's MidiManager.openBluetoothDevice invokes this callback as soon as
        // BluetoothMidiDevice binds, before BLE GATT actually connects. Stay "connecting"
        // until the GATT connection reaches STATE_CONNECTED.
        if (isGattConnected(ctx, link.btDevice)) {
            link.state = "connected";
            startRssiMonitor(link);
        } else {
            link.state = "connecting";
        }
    }

    private static void startRssiMonitor(final Link link) {
        if (link.cancelled || link.rssiGatt != null || link.btDevice == null) return;
        try {
            BluetoothGattCallback cb = new BluetoothGattCallback() {
                @Override
                public void onConnectionStateChange(BluetoothGatt g, int status, int newState) {
                    boolean alive;
                    synchronized (OpenRigBluetooth.class) {
                        alive = !link.cancelled && link.rssiGatt == g && "connected".equals(link.state);
                        if (alive && newState == BluetoothProfile.STATE_CONNECTED) {
                            link.rssiConnected = true;
                            scheduleRssiPollLocked();
                        } else if (newState == BluetoothProfile.STATE_DISCONNECTED) {
                            link.rssiConnected = false;
                            if (link.rssiGatt == g) {
                                link.rssiGatt = null;
                                if ("connected".equals(link.state)) link.stale = true;
                            }
                        }
                    }
                    if (alive && newState == BluetoothProfile.STATE_CONNECTED) {
                        try { g.readRemoteRssi(); } catch (SecurityException ignored) { }
                        try { g.discoverServices(); } catch (SecurityException ignored) { }
                    } else if (!alive || newState == BluetoothProfile.STATE_DISCONNECTED) {
                        try { g.close(); } catch (Exception ignored) { }
                    }
                }

                @Override
                public void onServiceChanged(BluetoothGatt g) {
                    // Peripheral's GATT database changed (e.g. phone BLE-MIDI app restarted with new handles):
                    // drop this stale MidiDevice so OpenRig auto-reconnects to the fresh MIDI service handles.
                    synchronized (OpenRigBluetooth.class) {
                        if (!link.cancelled && link.rssiGatt == g && "connected".equals(link.state)) {
                            link.stale = true;
                        }
                    }
                }

                @Override
                public void onServicesDiscovered(BluetoothGatt g, int status) {
                    if (status != BluetoothGatt.GATT_SUCCESS) return;
                    if (g.getService(MIDI_SERVICE) == null) {
                        synchronized (OpenRigBluetooth.class) {
                            if (!link.cancelled && link.rssiGatt == g && "connected".equals(link.state)) {
                                link.stale = true;
                            }
                        }
                    }
                }

                @Override
                public void onReadRemoteRssi(BluetoothGatt g, int rssi, int status) {
                    if (status == BluetoothGatt.GATT_SUCCESS && rssi < 0) {
                        synchronized (OpenRigBluetooth.class) {
                            if (!link.cancelled && link.rssiGatt == g) link.rssi = rssi;
                        }
                    }
                }
            };
            link.rssiGatt = Build.VERSION.SDK_INT >= 23
                    ? link.btDevice.connectGatt(link.appCtx, false, cb, BluetoothDevice.TRANSPORT_LE)
                    : link.btDevice.connectGatt(link.appCtx, false, cb);
        } catch (SecurityException | IllegalArgumentException ignored) {
        }
    }

    private static void stopRssiMonitor(Link link) {
        link.rssiConnected = false;
        BluetoothGatt g = link.rssiGatt;
        link.rssiGatt = null;
        if (g != null) {
            try { g.disconnect(); } catch (Exception ignored) { }
            try { g.close(); } catch (Exception ignored) { }
        }
    }

    private static void scheduleRssiPollLocked() {
        if (rssiPollScheduled) return;
        rssiPollScheduled = true;
        handler().postDelayed(rssiPollTask, RSSI_POLL_MS);
    }

    private static void pollRssi() {
        List<BluetoothGatt> active = new ArrayList<>();
        synchronized (OpenRigBluetooth.class) {
            rssiPollScheduled = false;
            for (Link l : links.values()) {
                if (!l.cancelled && "connected".equals(l.state) && l.rssiGatt != null && l.rssiConnected) {
                    active.add(l.rssiGatt);
                }
            }
            if (!active.isEmpty()) scheduleRssiPollLocked();
        }
        for (BluetoothGatt g : active) {
            try { g.readRemoteRssi(); } catch (SecurityException ignored) { }
        }
    }

    private static boolean devicePresent(Context ctx, int deviceId) {
        if (deviceId < 0) return false;
        MidiManager m = OpenRigMidi.manager(ctx);
        if (m == null) return false;
        for (MidiDeviceInfo info : OpenRigMidi.infos(m)) {
            if (info.getId() == deviceId) return true;
        }
        return false;
    }

    /** A connected device whose BLE GATT link dropped, whose GATT services changed, or that Android no longer lists. */
    private static boolean lost(Context ctx, Link link) {
        if (!"connected".equals(link.state)) return false;
        return link.stale || !isGattConnected(ctx, link.btDevice) || !devicePresent(ctx, link.deviceId);
    }

    private static void drop(Link link) {
        link.cancelled = true;
        links.remove(link.address);
        stopRssiMonitor(link);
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
            if ("connecting".equals(l.state) && l.device != null) {
                if (!devicePresent(ctx, l.deviceId)) {
                    OpenRigMidi.release(l.deviceId);
                    l.device = null;
                    l.state = "failed";
                } else if (isGattConnected(ctx, l.btDevice)) {
                    l.state = "connected";
                    startRssiMonitor(l);
                }
            } else if ("connected".equals(l.state) && lost(ctx, l)) {
                stopRssiMonitor(l);
                if (l.device != null) {
                    OpenRigMidi.release(l.deviceId);
                    l.device = null;
                }
                l.state = "lost";
            }
            out.add(l.address + "\t" + l.name.replace('\t', ' ') + "\t" + l.state + "\t" + l.deviceId + "\t" + (now - l.since) + "\t" + l.rssi);
        }
        return out.toArray(new String[0]);
    }
}
