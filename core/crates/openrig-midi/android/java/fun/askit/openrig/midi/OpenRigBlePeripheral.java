package fun.askit.openrig.midi;

import android.Manifest;
import android.app.Activity;
import android.bluetooth.BluetoothAdapter;
import android.bluetooth.BluetoothDevice;
import android.bluetooth.BluetoothGatt;
import android.bluetooth.BluetoothGattCallback;
import android.bluetooth.BluetoothGattCharacteristic;
import android.bluetooth.BluetoothGattDescriptor;
import android.bluetooth.BluetoothGattServer;
import android.bluetooth.BluetoothGattServerCallback;
import android.bluetooth.BluetoothGattService;
import android.bluetooth.BluetoothManager;
import android.bluetooth.BluetoothProfile;
import android.bluetooth.le.AdvertiseCallback;
import android.bluetooth.le.AdvertiseData;
import android.bluetooth.le.AdvertiseSettings;
import android.bluetooth.le.BluetoothLeAdvertiser;
import android.content.Context;
import android.content.Intent;
import android.content.pm.PackageManager;
import android.os.Build;
import android.os.Handler;
import android.os.HandlerThread;
import android.os.ParcelUuid;
import android.os.SystemClock;

import java.util.ArrayList;
import java.util.LinkedHashMap;
import java.util.List;
import java.util.Map;
import java.util.UUID;

/**
 * This device as a Bluetooth LE MIDI <em>peripheral</em>: a GATT server with the standard BLE MIDI
 * service, advertised so any BLE MIDI host (Android, macOS, iOS, Windows, Linux) can connect,
 * subscribe and receive notifications. For OpenRig's Rust side ({@code openrig-midi},
 * {@code src/android/peripheral.rs}), which builds the BLE MIDI packets and does the flow control;
 * this class only moves bytes. Generic: nothing app-specific.
 *
 * <p>Threading: {@link #send} is called from the app's UI thread and only notifies (no waiting).
 * Bluetooth callbacks arrive on binder threads; advertising starts and restarts on a handler
 * thread of its own. Rust learns about changes through {@code nativeChanged} and polls
 * {@link #status}.
 *
 * <p>Flow control: Android wants {@code onNotificationSent} before the next notification to a
 * device. {@link #send} returns how many devices a packet went to; when every one of them has
 * confirmed, {@code nativeSent} tells Rust to send what queued meanwhile.
 */
public final class OpenRigBlePeripheral {
    static final UUID MIDI_SERVICE = UUID.fromString("03B80E5A-EDE8-4B33-A751-6CE34EC4C700");
    static final UUID MIDI_IO = UUID.fromString("7772E5DB-3868-4112-A1A9-F2669D106BF3");
    static final UUID CCCD = UUID.fromString("00002902-0000-1000-8000-00805f9b34fb");

    /** Bytes from a host (a BLE MIDI packet written to the characteristic). */
    static native void nativeReceived(byte[] packet, long nanos);

    /** Every device a packet went to has confirmed it: the next may go. */
    static native void nativeSent();

    /** Connections, subscriptions or advertising changed: poll {@link #status}. */
    static native void nativeChanged();

    private static final class Host {
        final BluetoothDevice device;
        String name;
        boolean subscribed;
        int mtu = 23;
        /** The client link used only to ask for a short connection interval. */
        BluetoothGatt priority;
        final long since = SystemClock.elapsedRealtime();

        Host(BluetoothDevice device, String name) {
            this.device = device;
            this.name = name;
        }
    }

    private static Context app;
    private static BluetoothManager manager;
    private static BluetoothGattServer server;
    private static BluetoothGattCharacteristic io;
    private static BluetoothLeAdvertiser advertiser;
    private static boolean wanted;
    private static boolean advertising;
    private static boolean lowLatency = true;
    private static String error = "";
    /**
     * The Bluetooth name didn't fit the scan reply (29 bytes): advertising runs without it, and
     * hosts list this device without a name until it's shorter ({@link #setDeviceName}).
     */
    private static boolean nameHidden;
    private static final Map<String, Host> hosts = new LinkedHashMap<>();
    /** Notifications sent and not yet confirmed. */
    private static int unconfirmed;
    private static long lastSendMs;
    private static Handler handler;

    private OpenRigBlePeripheral() {
    }

    private static synchronized Handler handler() {
        if (handler == null) {
            HandlerThread t = new HandlerThread("openrig-ble-peripheral");
            t.start();
            handler = new Handler(t.getLooper());
        }
        return handler;
    }

    private static void changed() {
        try {
            nativeChanged();
        } catch (UnsatisfiedLinkError ignored) {
            // Rust registers the natives before it starts us; nothing to tell before that.
        }
    }

    // --- Permissions and state ------------------------------------------------------------------

    /** Runtime permissions this needs that aren't granted (Android 12+: "Nearby devices"). */
    public static String[] missingPermissions(Context ctx) {
        List<String> need = new ArrayList<>();
        if (Build.VERSION.SDK_INT >= 31) {
            for (String p : new String[] {Manifest.permission.BLUETOOTH_ADVERTISE, Manifest.permission.BLUETOOTH_CONNECT}) {
                if (ctx.checkSelfPermission(p) != PackageManager.PERMISSION_GRANTED) need.add(p);
            }
        }
        return need.toArray(new String[0]);
    }

    /**
     * Shows Android's permission prompt for what {@link #missingPermissions} lists, plus the
     * notification permission (Android 13+) the background service's notice uses. False when
     * {@code ctx} isn't an activity.
     */
    public static boolean requestPermissions(Context ctx) {
        if (!(ctx instanceof Activity)) return false;
        List<String> ask = new ArrayList<>();
        for (String p : missingPermissions(ctx)) ask.add(p);
        if (Build.VERSION.SDK_INT >= 33 && ctx.checkSelfPermission("android.permission.POST_NOTIFICATIONS") != PackageManager.PERMISSION_GRANTED) {
            ask.add("android.permission.POST_NOTIFICATIONS");
        }
        if (ask.isEmpty()) return true;
        final Activity a = (Activity) ctx;
        final String[] perms = ask.toArray(new String[0]);
        a.runOnUiThread(() -> a.requestPermissions(perms, 0x0B1E));
        return true;
    }

    /** 0 no Bluetooth LE, 1 off, 2 on, 3 on but no peripheral mode (can't advertise). */
    public static int adapterState(Context ctx) {
        BluetoothManager m = (BluetoothManager) ctx.getSystemService(Context.BLUETOOTH_SERVICE);
        BluetoothAdapter a = m == null ? null : m.getAdapter();
        if (a == null || !ctx.getPackageManager().hasSystemFeature(PackageManager.FEATURE_BLUETOOTH_LE)) return 0;
        if (!a.isEnabled()) return 1;
        try {
            if (!a.isMultipleAdvertisementSupported() || a.getBluetoothLeAdvertiser() == null) return 3;
        } catch (SecurityException e) {
            return 2;
        }
        return 2;
    }

    /** The name hosts see this device as (its Bluetooth name); empty when unknown. */
    public static String deviceName(Context ctx) {
        try {
            BluetoothManager m = (BluetoothManager) ctx.getSystemService(Context.BLUETOOTH_SERVICE);
            BluetoothAdapter a = m == null ? null : m.getAdapter();
            String n = a == null ? null : a.getName();
            return n == null ? "" : n;
        } catch (SecurityException e) {
            return "";
        }
    }

    /**
     * Renames this device's Bluetooth name (the name hosts list it under; Android has no
     * per-app advertised name, so this is the phone's name for every Bluetooth device). Advertises
     * again under the new name. False if Android refused.
     */
    public static boolean setDeviceName(Context ctx, String name) {
        if (name == null || name.trim().isEmpty()) return false;
        try {
            BluetoothManager m = (BluetoothManager) ctx.getSystemService(Context.BLUETOOTH_SERVICE);
            BluetoothAdapter a = m == null ? null : m.getAdapter();
            if (a == null || !a.setName(name.trim())) return false;
        } catch (SecurityException e) {
            return false;
        }
        synchronized (OpenRigBlePeripheral.class) {
            nameHidden = false;
        }
        // The adapter takes a moment to apply the name.
        handler().postDelayed(() -> {
            synchronized (OpenRigBlePeripheral.class) {
                stopAdvertising();
                advertise();
            }
            changed();
        }, 600);
        return true;
    }

    /** Asks Android to turn Bluetooth on (a system dialog). */
    public static boolean requestEnable(Context ctx) {
        if (!(ctx instanceof Activity)) return false;
        final Activity a = (Activity) ctx;
        a.runOnUiThread(() -> {
            try {
                a.startActivityForResult(new Intent(BluetoothAdapter.ACTION_REQUEST_ENABLE), 0x0B1F);
            } catch (Exception ignored) {
            }
        });
        return true;
    }

    /**
     * Status, one line per item, tab-separated: {@code state\t<wanted 0|1>\t<advertising 0|1>\t<error>}
     * then {@code host\t<address>\t<name>\t<subscribed 0|1>\t<mtu>\t<ms connected>} per host.
     */
    public static synchronized String[] status() {
        List<String> out = new ArrayList<>();
        out.add("state\t" + (wanted ? 1 : 0) + "\t" + (advertising ? 1 : 0) + "\t" + error.replace('\t', ' ') + "\t" + (nameHidden ? 1 : 0));
        long now = SystemClock.elapsedRealtime();
        for (Host h : hosts.values()) {
            out.add("host\t" + h.device.getAddress() + "\t" + h.name.replace('\t', ' ') + "\t" + (h.subscribed ? 1 : 0) + "\t" + h.mtu + "\t" + (now - h.since));
        }
        return out.toArray(new String[0]);
    }

    /** Ask hosts for a 7.5-15 ms connection interval when they subscribe (on by default). */
    public static synchronized void setLowLatency(boolean on) {
        lowLatency = on;
    }

    // --- Start / stop ---------------------------------------------------------------------------

    /**
     * Opens the GATT server and starts advertising; non-blocking. False with {@link #status}'s
     * error set when it can't (no Bluetooth, off, permission missing, no peripheral mode).
     * Also starts {@link OpenRigBleService} so the link survives the app going to the background,
     * when the app's manifest declares it.
     */
    public static synchronized boolean start(Context ctx) {
        app = ctx.getApplicationContext();
        wanted = true;
        if (missingPermissions(app).length > 0) return fail("Bluetooth permission (Nearby devices) not granted");
        switch (adapterState(app)) {
            case 0: return fail("This device has no Bluetooth LE");
            case 1: return fail("Bluetooth is off");
            case 3: return fail("This device can't act as a Bluetooth LE peripheral");
            default: break;
        }
        manager = (BluetoothManager) app.getSystemService(Context.BLUETOOTH_SERVICE);
        try {
            if (server == null) {
                server = manager.openGattServer(app, gattCallback);
                if (server == null) return fail("Couldn't open the Bluetooth GATT server");
                io = new BluetoothGattCharacteristic(MIDI_IO,
                        BluetoothGattCharacteristic.PROPERTY_READ
                                | BluetoothGattCharacteristic.PROPERTY_WRITE_NO_RESPONSE
                                | BluetoothGattCharacteristic.PROPERTY_NOTIFY,
                        BluetoothGattCharacteristic.PERMISSION_READ | BluetoothGattCharacteristic.PERMISSION_WRITE);
                io.addDescriptor(new BluetoothGattDescriptor(CCCD,
                        BluetoothGattDescriptor.PERMISSION_READ | BluetoothGattDescriptor.PERMISSION_WRITE));
                BluetoothGattService service = new BluetoothGattService(MIDI_SERVICE, BluetoothGattService.SERVICE_TYPE_PRIMARY);
                service.addCharacteristic(io);
                server.addService(service);
            }
        } catch (SecurityException e) {
            return fail("Bluetooth permission refused: " + e.getMessage());
        }
        error = "";
        OpenRigBleService.start(app);
        handler().post(OpenRigBlePeripheral::advertise);
        changed();
        return true;
    }

    private static boolean fail(String why) {
        error = why;
        changed();
        return false;
    }

    /** Stops advertising, drops every host and closes the server. */
    public static synchronized void stop() {
        wanted = false;
        stopAdvertising();
        try {
            for (Host h : hosts.values()) {
                if (h.priority != null) h.priority.close();
                if (server != null) server.cancelConnection(h.device);
            }
            if (server != null) server.close();
        } catch (SecurityException ignored) {
        }
        hosts.clear();
        server = null;
        unconfirmed = 0;
        if (app != null) OpenRigBleService.stop(app);
        changed();
    }

    private static synchronized void advertise() {
        if (!wanted || advertising || server == null) return;
        try {
            BluetoothAdapter adapter = manager.getAdapter();
            advertiser = adapter.getBluetoothLeAdvertiser();
            if (advertiser == null) {
                fail("Bluetooth turned off");
                return;
            }
            AdvertiseSettings settings = new AdvertiseSettings.Builder()
                    .setAdvertiseMode(AdvertiseSettings.ADVERTISE_MODE_LOW_LATENCY)
                    .setTxPowerLevel(AdvertiseSettings.ADVERTISE_TX_POWER_HIGH)
                    .setConnectable(true)
                    .setTimeout(0)
                    .build();
            // The 128-bit service UUID fills most of the 31-byte packet: the name goes in the scan reply.
            AdvertiseData data = new AdvertiseData.Builder().setIncludeTxPowerLevel(false)
                    .addServiceUuid(new ParcelUuid(MIDI_SERVICE)).build();
            // A name over 29 bytes would fail the whole advertisement: then it runs without one.
            AdvertiseData reply = new AdvertiseData.Builder().setIncludeDeviceName(!nameHidden).build();
            advertiser.startAdvertising(settings, data, reply, advertiseCallback);
        } catch (SecurityException e) {
            fail("Bluetooth permission refused: " + e.getMessage());
        } catch (Exception e) {
            fail("Couldn't advertise: " + e);
        }
    }

    private static synchronized void stopAdvertising() {
        try {
            if (advertiser != null) advertiser.stopAdvertising(advertiseCallback);
        } catch (Exception ignored) {
        }
        advertising = false;
    }

    /** A connection takes the controller's advertising set on many phones: advertise again. */
    private static void readvertise() {
        handler().postDelayed(() -> {
            synchronized (OpenRigBlePeripheral.class) {
                stopAdvertising();
                advertise();
            }
        }, 300);
    }

    private static final AdvertiseCallback advertiseCallback = new AdvertiseCallback() {
        @Override
        public void onStartSuccess(AdvertiseSettings settingsInEffect) {
            synchronized (OpenRigBlePeripheral.class) {
                advertising = true;
                error = "";
            }
            changed();
        }

        @Override
        public void onStartFailure(int errorCode) {
            synchronized (OpenRigBlePeripheral.class) {
                // 3 = already started: that's advertising.
                advertising = errorCode == ADVERTISE_FAILED_ALREADY_STARTED;
                if (errorCode == ADVERTISE_FAILED_DATA_TOO_LARGE && !nameHidden) {
                    nameHidden = true;
                    advertise();
                    return;
                }
                if (!advertising) error = "Couldn't start advertising (error " + errorCode + ")";
            }
            changed();
        }
    };

    // --- Sending --------------------------------------------------------------------------------

    /**
     * Notifies one BLE MIDI packet to every subscribed host. Returns how many hosts it went to
     * (0: nobody subscribed, or the stack refused it). When that many confirmations are in,
     * {@code nativeSent} fires.
     */
    public static int send(byte[] packet) {
        BluetoothGattServer s;
        BluetoothGattCharacteristic c;
        List<BluetoothDevice> targets = new ArrayList<>();
        synchronized (OpenRigBlePeripheral.class) {
            s = server;
            c = io;
            if (s == null) return 0;
            for (Host h : hosts.values()) if (h.subscribed) targets.add(h.device);
            // Counted before notifying: a confirmation can arrive before notify returns.
            unconfirmed += targets.size();
            lastSendMs = SystemClock.uptimeMillis();
        }
        int sent = 0;
        for (BluetoothDevice d : targets) {
            try {
                boolean ok;
                if (Build.VERSION.SDK_INT >= 33) {
                    ok = s.notifyCharacteristicChanged(d, c, false, packet) == BluetoothGatt.GATT_SUCCESS;
                } else {
                    synchronized (OpenRigBlePeripheral.class) {
                        c.setValue(packet);
                        ok = s.notifyCharacteristicChanged(d, c, false);
                    }
                }
                if (ok) sent++;
            } catch (SecurityException | IllegalArgumentException ignored) {
            }
        }
        int failed = targets.size() - sent;
        if (failed > 0) {
            synchronized (OpenRigBlePeripheral.class) {
                unconfirmed = Math.max(0, unconfirmed - failed);
            }
        }
        return sent;
    }

    private static void confirmed() {
        boolean all;
        synchronized (OpenRigBlePeripheral.class) {
            if (unconfirmed > 0) unconfirmed--;
            all = unconfirmed == 0;
        }
        if (all) {
            try {
                nativeSent();
            } catch (UnsatisfiedLinkError ignored) {
            }
        }
    }

    /** Clears a confirmation that never came (a host vanished mid-send). */
    public static synchronized void resetFlow() {
        unconfirmed = 0;
    }

    // --- GATT server callbacks ------------------------------------------------------------------

    private static String describe(BluetoothDevice d) {
        try {
            String n = d.getName();
            return n != null && !n.isEmpty() ? n : d.getAddress();
        } catch (SecurityException e) {
            return d.getAddress();
        }
    }

    private static void askForShortInterval(Host h) {
        if (!lowLatency || h.priority != null || app == null) return;
        try {
            // The server side has no API for it; a client link on the same connection does.
            h.priority = h.device.connectGatt(app, false, new BluetoothGattCallback() {
                @Override
                public void onConnectionStateChange(BluetoothGatt gatt, int status, int newState) {
                    if (newState == BluetoothProfile.STATE_CONNECTED) {
                        try {
                            gatt.requestConnectionPriority(BluetoothGatt.CONNECTION_PRIORITY_HIGH);
                        } catch (SecurityException ignored) {
                        }
                    }
                }
            }, BluetoothDevice.TRANSPORT_LE);
        } catch (SecurityException ignored) {
        }
    }

    private static final BluetoothGattServerCallback gattCallback = new BluetoothGattServerCallback() {
        @Override
        public void onConnectionStateChange(BluetoothDevice device, int st, int newState) {
            synchronized (OpenRigBlePeripheral.class) {
                String key = device.getAddress();
                if (newState == BluetoothProfile.STATE_CONNECTED) {
                    if (!hosts.containsKey(key)) hosts.put(key, new Host(device, describe(device)));
                } else {
                    Host h = hosts.remove(key);
                    if (h != null && h.priority != null) {
                        try {
                            h.priority.close();
                        } catch (SecurityException ignored) {
                        }
                    }
                    unconfirmed = 0;
                }
            }
            readvertise();
            changed();
            try {
                nativeSent();
            } catch (UnsatisfiedLinkError ignored) {
            }
        }

        @Override
        public void onMtuChanged(BluetoothDevice device, int mtu) {
            synchronized (OpenRigBlePeripheral.class) {
                Host h = hosts.get(device.getAddress());
                if (h != null) h.mtu = mtu;
            }
            changed();
        }

        @Override
        public void onNotificationSent(BluetoothDevice device, int status) {
            confirmed();
        }

        @Override
        public void onCharacteristicReadRequest(BluetoothDevice device, int requestId, int offset, BluetoothGattCharacteristic c) {
            // The spec: reading the MIDI characteristic returns no payload.
            try {
                server.sendResponse(device, requestId, BluetoothGatt.GATT_SUCCESS, 0, new byte[0]);
            } catch (Exception ignored) {
            }
        }

        @Override
        public void onCharacteristicWriteRequest(BluetoothDevice device, int requestId, BluetoothGattCharacteristic c,
                boolean preparedWrite, boolean responseNeeded, int offset, byte[] value) {
            long t = SystemClock.elapsedRealtimeNanos();
            try {
                if (responseNeeded) server.sendResponse(device, requestId, BluetoothGatt.GATT_SUCCESS, 0, null);
            } catch (Exception ignored) {
            }
            if (value != null && value.length > 0) {
                try {
                    nativeReceived(value, t);
                } catch (UnsatisfiedLinkError ignored) {
                }
            }
        }

        @Override
        public void onDescriptorReadRequest(BluetoothDevice device, int requestId, int offset, BluetoothGattDescriptor d) {
            boolean sub;
            synchronized (OpenRigBlePeripheral.class) {
                Host h = hosts.get(device.getAddress());
                sub = h != null && h.subscribed;
            }
            try {
                server.sendResponse(device, requestId, BluetoothGatt.GATT_SUCCESS, 0,
                        sub ? BluetoothGattDescriptor.ENABLE_NOTIFICATION_VALUE : BluetoothGattDescriptor.DISABLE_NOTIFICATION_VALUE);
            } catch (Exception ignored) {
            }
        }

        @Override
        public void onDescriptorWriteRequest(BluetoothDevice device, int requestId, BluetoothGattDescriptor d,
                boolean preparedWrite, boolean responseNeeded, int offset, byte[] value) {
            Host subscribedNow = null;
            synchronized (OpenRigBlePeripheral.class) {
                Host h = hosts.get(device.getAddress());
                if (h == null) {
                    h = new Host(device, describe(device));
                    hosts.put(device.getAddress(), h);
                }
                if (CCCD.equals(d.getUuid()) && value != null && value.length >= 1) {
                    boolean on = (value[0] & 0x01) != 0;
                    if (on && !h.subscribed) subscribedNow = h;
                    h.subscribed = on;
                }
            }
            try {
                if (responseNeeded) server.sendResponse(device, requestId, BluetoothGatt.GATT_SUCCESS, 0, null);
            } catch (Exception ignored) {
            }
            if (subscribedNow != null) askForShortInterval(subscribedNow);
            changed();
        }
    };
}
