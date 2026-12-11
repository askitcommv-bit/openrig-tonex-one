package fun.askit.openrig.usb;

import android.app.PendingIntent;
import android.content.Context;
import android.content.Intent;
import android.hardware.usb.UsbDevice;
import android.hardware.usb.UsbDeviceConnection;
import android.hardware.usb.UsbEndpoint;
import android.hardware.usb.UsbInterface;
import android.hardware.usb.UsbManager;
import android.os.Build;

import java.util.ArrayList;
import java.util.List;

/**
 * Android's USB host API for OpenRig's Rust USB layer ({@code openrig-usb}, {@code src/android.rs}).
 *
 * <p>Generic: it knows nothing about any device. Rust calls it through JNI from worker threads,
 * never the UI thread: transfers block up to their timeout. Devices are named by
 * {@link UsbDevice#getDeviceName()}. Lists come back as tab-separated lines so the JNI side stays
 * small.
 */
public final class OpenRigUsb {
    private final UsbDevice device;
    private final UsbDeviceConnection connection;

    private OpenRigUsb(UsbDevice device, UsbDeviceConnection connection) {
        this.device = device;
        this.connection = connection;
    }

    static UsbManager manager(Context ctx) {
        return (UsbManager) ctx.getSystemService(Context.USB_SERVICE);
    }

    static UsbDevice find(Context ctx, String name) {
        UsbManager m = manager(ctx);
        return m == null ? null : m.getDeviceList().get(name);
    }

    static String clean(String s) {
        return s == null ? "" : s.replace('\t', ' ').replace('\n', ' ');
    }

    /** One line per device: name, VID, PID (decimal), manufacturer, product. No permission needed. */
    public static String[] devices(Context ctx) {
        UsbManager m = manager(ctx);
        if (m == null) {
            return new String[0];
        }
        List<String> out = new ArrayList<>();
        for (UsbDevice d : m.getDeviceList().values()) {
            String maker = "", product = "";
            try {
                maker = clean(d.getManufacturerName());
                product = clean(d.getProductName());
            } catch (SecurityException e) {
                // Some builds guard the strings behind the permission; the IDs are enough.
            }
            out.add(d.getDeviceName() + "\t" + d.getVendorId() + "\t" + d.getProductId() + "\t" + maker + "\t" + product);
        }
        return out.toArray(new String[0]);
    }

    public static boolean hasPermission(Context ctx, String name) {
        UsbDevice d = find(ctx, name);
        UsbManager m = manager(ctx);
        return d != null && m != null && m.hasPermission(d);
    }

    /**
     * Shows Android's permission prompt for the device; false when it's gone. The answer is read
     * with {@link #hasPermission}: the broadcast below goes to nobody, it only completes the call.
     */
    public static boolean requestPermission(Context ctx, String name) {
        UsbDevice d = find(ctx, name);
        UsbManager m = manager(ctx);
        if (d == null || m == null) {
            return false;
        }
        if (m.hasPermission(d)) {
            return true;
        }
        // Explicit (package set) and mutable: Android fills in the device and the answer.
        Intent intent = new Intent(ctx.getPackageName() + ".OPENRIG_USB_PERMISSION").setPackage(ctx.getPackageName());
        int flags = Build.VERSION.SDK_INT >= 31 ? PendingIntent.FLAG_MUTABLE : 0;
        m.requestPermission(d, PendingIntent.getBroadcast(ctx, 0, intent, flags));
        return true;
    }

    /** The open device, or null (no permission, or gone). */
    public static OpenRigUsb open(Context ctx, String name) {
        UsbDevice d = find(ctx, name);
        UsbManager m = manager(ctx);
        if (d == null || m == null || !m.hasPermission(d)) {
            return null;
        }
        UsbDeviceConnection c = m.openDevice(d);
        return c == null ? null : new OpenRigUsb(d, c);
    }

    /** One line per interface (every alternate setting): number, alternate, class, subclass,
     *  protocol, then endpoints as {@code address:attributes:maxPacket} joined by commas. */
    public String[] interfaces() {
        String[] out = new String[device.getInterfaceCount()];
        for (int i = 0; i < out.length; i++) {
            UsbInterface f = device.getInterface(i);
            StringBuilder eps = new StringBuilder();
            for (int e = 0; e < f.getEndpointCount(); e++) {
                UsbEndpoint ep = f.getEndpoint(e);
                if (e > 0) {
                    eps.append(',');
                }
                eps.append(ep.getAddress()).append(':').append(ep.getAttributes()).append(':').append(ep.getMaxPacketSize());
            }
            out[i] = f.getId() + "\t" + f.getAlternateSetting() + "\t" + f.getInterfaceClass() + "\t"
                    + f.getInterfaceSubclass() + "\t" + f.getInterfaceProtocol() + "\t" + eps;
        }
        return out;
    }

    public byte[] rawDescriptors() {
        return connection.getRawDescriptors();
    }

    private UsbInterface iface(int number) {
        for (int i = 0; i < device.getInterfaceCount(); i++) {
            UsbInterface f = device.getInterface(i);
            if (f.getId() == number && f.getAlternateSetting() == 0) {
                return f;
            }
        }
        return null;
    }

    /** Claims interface {@code number}; {@code force} detaches a kernel driver bound to it. */
    public boolean claim(int number, boolean force) {
        UsbInterface f = iface(number);
        return f != null && connection.claimInterface(f, force);
    }

    public boolean release(int number) {
        UsbInterface f = iface(number);
        return f != null && connection.releaseInterface(f);
    }

    /** A control transfer; the byte count, or -1 on error or timeout. */
    public int control(int requestType, int request, int value, int index, byte[] buf, int len, int timeoutMs) {
        return connection.controlTransfer(requestType, request, value, index, buf, len, timeoutMs);
    }

    /** An interrupt or bulk transfer on the endpoint with this address (direction bit included);
     *  the byte count, or -1 on error or timeout. Android's bulkTransfer serves interrupt
     *  endpoints too. */
    public int transfer(int address, byte[] buf, int len, int timeoutMs) {
        for (int i = 0; i < device.getInterfaceCount(); i++) {
            UsbInterface f = device.getInterface(i);
            for (int e = 0; e < f.getEndpointCount(); e++) {
                UsbEndpoint ep = f.getEndpoint(e);
                if (ep.getAddress() == address) {
                    return connection.bulkTransfer(ep, buf, len, timeoutMs);
                }
            }
        }
        return -1;
    }

    public void close() {
        connection.close();
    }
}
