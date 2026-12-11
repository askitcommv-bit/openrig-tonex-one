package fun.askit.openrig.core;

import android.content.Context;
import android.hardware.Sensor;
import android.hardware.SensorEvent;
import android.hardware.SensorEventListener;
import android.hardware.SensorManager;
import android.os.Handler;
import android.os.HandlerThread;

/**
 * The device's tilt (pitch and roll, degrees) from the game rotation vector (gyroscope +
 * accelerometer, no compass, so no magnetic drift), or the accelerometer alone where there's no
 * gyroscope. For openrig-core's {@code platform::motion}. Readings
 * arrive on a sensor thread of their own and go straight to {@code nativeTilt}.
 */
public final class OpenRigMotion {
    static native void nativeTilt(float pitchDeg, float rollDeg, long nanos);

    private static SensorManager sm;
    private static SensorEventListener listener;
    private static HandlerThread thread;
    private static final float[] rot = new float[9];
    private static final float[] ori = new float[3];
    private static float[] gravity;

    private OpenRigMotion() {
    }

    /** True when the device has a sensor to read tilt from. */
    public static boolean available(Context ctx) {
        SensorManager m = (SensorManager) ctx.getSystemService(Context.SENSOR_SERVICE);
        return m != null && (m.getDefaultSensor(Sensor.TYPE_GAME_ROTATION_VECTOR) != null || m.getDefaultSensor(Sensor.TYPE_ACCELEROMETER) != null);
    }

    /** Starts readings (about 100 a second). False when there's no sensor. */
    public static synchronized boolean start(Context ctx) {
        if (listener != null) return true;
        sm = (SensorManager) ctx.getSystemService(Context.SENSOR_SERVICE);
        if (sm == null) return false;
        Sensor s = sm.getDefaultSensor(Sensor.TYPE_GAME_ROTATION_VECTOR);
        final boolean fused = s != null;
        if (s == null) s = sm.getDefaultSensor(Sensor.TYPE_ACCELEROMETER);
        if (s == null) return false;
        thread = new HandlerThread("openrig-motion");
        thread.start();
        gravity = null;
        listener = new SensorEventListener() {
            @Override
            public void onSensorChanged(SensorEvent e) {
                float pitch;
                float roll;
                if (fused) {
                    SensorManager.getRotationMatrixFromVector(rot, e.values);
                    SensorManager.getOrientation(rot, ori);
                    pitch = (float) Math.toDegrees(ori[1]);
                    roll = (float) Math.toDegrees(ori[2]);
                } else {
                    // Low-pass the accelerometer to gravity, then angles from it.
                    if (gravity == null) gravity = e.values.clone();
                    for (int i = 0; i < 3; i++) gravity[i] += 0.25f * (e.values[i] - gravity[i]);
                    double x = gravity[0], y = gravity[1], z = gravity[2];
                    pitch = (float) Math.toDegrees(Math.atan2(-y, Math.sqrt(x * x + z * z)));
                    roll = (float) Math.toDegrees(Math.atan2(x, z));
                }
                try {
                    nativeTilt(pitch, roll, e.timestamp);
                } catch (UnsatisfiedLinkError ignored) {
                }
            }

            @Override
            public void onAccuracyChanged(Sensor sensor, int accuracy) {
            }
        };
        return sm.registerListener(listener, s, 10_000, new Handler(thread.getLooper()));
    }

    public static synchronized void stop() {
        if (listener != null && sm != null) sm.unregisterListener(listener);
        listener = null;
        if (thread != null) thread.quitSafely();
        thread = null;
    }
}
