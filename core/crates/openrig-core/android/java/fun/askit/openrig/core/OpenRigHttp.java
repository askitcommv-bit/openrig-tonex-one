package fun.askit.openrig.core;

import java.io.ByteArrayOutputStream;
import java.io.File;
import java.io.FileOutputStream;
import java.io.IOException;
import java.io.InputStream;
import java.io.OutputStream;
import java.net.HttpURLConnection;
import java.net.URL;
import java.net.UnknownHostException;

/**
 * HTTP for {@code openrig_core::platform::http} on Android, over {@code HttpURLConnection} (the
 * system's TLS, certificates and proxy). Rust calls it from worker threads; every call blocks the
 * calling thread until done.
 *
 * <p>Redirects are followed by hand (up to 10) so a redirect to another host or from {@code http}
 * up to {@code https} works too; {@code https} down to {@code http} is refused, and an
 * {@code Authorization} header never goes on to another host. A caller that follows redirects
 * itself gets the 3xx back with its {@code location}.
 */
public final class OpenRigHttp {
    private static final int MAX_REDIRECTS = 10;
    private static final int CHUNK = 64 * 1024;
    /** Progress at most this often (ms), plus at the end. */
    private static final long PROGRESS_MS = 100;

    /** Registered by Rust: progress of {@link #download}, on the calling thread; false = cancel. */
    static native boolean nativeProgress(long token, long received, long total);

    /** One answer. {@code error} set means the request failed (no status). */
    public static final class Response {
        public int status;
        public byte[] body;
        public String finalUrl;
        public String contentType;
        /** The Location header of a redirect handed back (follow = false). */
        public String location;
        public String error;
    }

    private OpenRigHttp() {}

    /** GET with the whole body in memory (error bodies too), failing beyond {@code maxBytes}. */
    public static Response get(String url, String[] headers, int connectMs, int readMs, int maxBytes) {
        return request("GET", url, headers, null, true, connectMs, readMs, maxBytes);
    }

    /**
     * Any method, with {@code body} (null or empty: none), the whole answer in memory (error
     * bodies too), failing beyond {@code maxBytes}. {@code follow} false hands a redirect back.
     */
    public static Response request(String method, String url, String[] headers, byte[] body, boolean follow,
                                   int connectMs, int readMs, int maxBytes) {
        Response r = new Response();
        HttpURLConnection c = null;
        try {
            c = open(method, url, headers, body, follow, connectMs, readMs, r);
            r.status = c.getResponseCode();
            r.contentType = c.getContentType();
            if (!follow && isRedirect(r.status)) r.location = c.getHeaderField("Location");
            InputStream in = r.status >= 400 ? c.getErrorStream() : c.getInputStream();
            ByteArrayOutputStream out = new ByteArrayOutputStream();
            if (in != null) {
                try (InputStream s = in) {
                    byte[] buf = new byte[CHUNK];
                    int n;
                    while ((n = s.read(buf)) > 0) {
                        if (out.size() + (long) n > maxBytes) throw new IOException("response exceeded " + maxBytes + " bytes");
                        out.write(buf, 0, n);
                    }
                }
            }
            r.body = out.toByteArray();
        } catch (Exception e) {
            r.error = message(e);
        } finally {
            if (c != null) c.disconnect();
        }
        return r;
    }

    /**
     * GET streamed to {@code dest + ".part"}, renamed to {@code dest} when complete. Calls
     * {@link #nativeProgress} with {@code token} as bytes arrive; a false answer cancels (the part
     * file is removed). A status that isn't 2xx is an error.
     */
    public static Response download(String url, String[] headers, int connectMs, int readMs, String dest, long token) {
        Response r = new Response();
        File out = new File(dest);
        File part = new File(dest + ".part");
        HttpURLConnection c = null;
        try {
            c = open("GET", url, headers, null, true, connectMs, readMs, r);
            r.status = c.getResponseCode();
            r.contentType = c.getContentType();
            if (r.status < 200 || r.status > 299) {
                r.error = "HTTP " + r.status;
                return r;
            }
            long total = c.getContentLengthLong();
            long received = 0;
            long last = 0;
            if (!nativeProgress(token, 0, total)) {
                r.error = "cancelled";
                return r;
            }
            try (InputStream in = c.getInputStream(); OutputStream os = new FileOutputStream(part)) {
                byte[] buf = new byte[CHUNK];
                int n;
                while ((n = in.read(buf)) > 0) {
                    os.write(buf, 0, n);
                    received += n;
                    long now = System.currentTimeMillis();
                    if (now - last >= PROGRESS_MS) {
                        last = now;
                        if (!nativeProgress(token, received, total)) {
                            r.error = "cancelled";
                            break;
                        }
                    }
                }
            }
            if (r.error == null) {
                if (total > 0 && received != total) {
                    r.error = "the download stopped at " + received + " of " + total + " bytes";
                } else {
                    nativeProgress(token, received, total);
                    if (out.exists() && !out.delete()) throw new IOException("can't replace " + dest);
                    if (!part.renameTo(out)) throw new IOException("can't move the download to " + dest);
                }
            }
        } catch (Exception e) {
            r.error = message(e);
        } finally {
            if (c != null) c.disconnect();
            if (r.error != null) part.delete();
        }
        return r;
    }

    private static boolean isRedirect(int code) {
        return code == 301 || code == 302 || code == 303 || code == 307 || code == 308;
    }

    private static final int[] DNS_RETRY_MS = { 350, 750, 1250 };

    /**
     * Connects and sends {@code body}, following redirects when {@code follow} (a 301 / 302 / 303
     * after a request with a body goes on as a GET, as browsers do; 307 / 308 repeat it); sets
     * {@code r.finalUrl}. {@code Authorization} stays with the first host.
     *
     * <p>Retries transient {@link UnknownHostException} with short backoff: on Android 12+ (notably
     * Samsung One UI), returning from an external browser via a deep link can deliver the intent a
     * few hundred ms before the OS unfreezes the resumed process's network/DNS access.
     */
    private static HttpURLConnection open(String method, String url, String[] headers, byte[] body, boolean follow,
                                          int connectMs, int readMs, Response r) throws IOException {
        for (int attempt = 0; ; attempt++) {
            try {
                return openOnce(method, url, headers, body, follow, connectMs, readMs, r);
            } catch (UnknownHostException e) {
                if (attempt >= DNS_RETRY_MS.length) throw e;
                try {
                    Thread.sleep(DNS_RETRY_MS[attempt]);
                } catch (InterruptedException ie) {
                    Thread.currentThread().interrupt();
                    throw e;
                }
            }
        }
    }

    private static HttpURLConnection openOnce(String method, String url, String[] headers, byte[] body, boolean follow,
                                              int connectMs, int readMs, Response r) throws IOException {
        URL u = new URL(url);
        final String firstHost = u.getHost();
        for (int hop = 0; ; hop++) {
            if (!"https".equals(u.getProtocol()) && !"http".equals(u.getProtocol())) {
                throw new IOException("unsupported URL: " + u.getProtocol());
            }
            HttpURLConnection c = (HttpURLConnection) u.openConnection();
            c.setInstanceFollowRedirects(false);
            c.setConnectTimeout(connectMs);
            c.setReadTimeout(readMs);
            c.setRequestMethod(method);
            boolean sameHost = u.getHost().equalsIgnoreCase(firstHost);
            if (headers != null) {
                for (int i = 0; i + 1 < headers.length; i += 2) {
                    if (!sameHost && "Authorization".equalsIgnoreCase(headers[i])) continue;
                    c.setRequestProperty(headers[i], headers[i + 1]);
                }
            }
            if (body != null && body.length > 0) {
                c.setDoOutput(true);
                c.setFixedLengthStreamingMode(body.length);
                try (OutputStream os = c.getOutputStream()) {
                    os.write(body);
                }
            }
            int code = c.getResponseCode();
            String loc = follow && isRedirect(code) ? c.getHeaderField("Location") : null;
            if (loc == null) {
                r.finalUrl = u.toString();
                return c;
            }
            c.disconnect();
            if (hop >= MAX_REDIRECTS) throw new IOException("too many redirects");
            URL next = new URL(u, loc);
            if ("https".equals(u.getProtocol()) && !"https".equals(next.getProtocol())) {
                throw new IOException("refused a redirect from https to " + next.getProtocol());
            }
            if (code != 307 && code != 308) {
                method = "GET";
                body = null;
            }
            u = next;
        }
    }

    private static String message(Exception e) {
        String m = e.getMessage();
        return e.getClass().getSimpleName() + (m != null ? ": " + m : "");
    }
}
