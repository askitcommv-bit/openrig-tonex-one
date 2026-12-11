package fun.askit.openrig.core;

import android.content.ComponentName;
import android.content.ContentResolver;
import android.content.Context;
import android.content.Intent;
import android.content.SharedPreferences;
import android.content.pm.ProviderInfo;
import android.database.Cursor;
import android.database.MatrixCursor;
import android.net.Uri;
import android.os.CancellationSignal;
import android.os.Handler;
import android.os.Looper;
import android.os.ParcelFileDescriptor;
import android.provider.DocumentsContract;
import android.provider.DocumentsContract.Document;
import android.provider.DocumentsContract.Root;
import android.provider.DocumentsProvider;
import android.webkit.MimeTypeMap;

import java.io.File;
import java.io.FileNotFoundException;
import java.io.IOException;

/**
 * Shows an OpenRig app's data folder in the system file picker and the Files app, as a storage
 * location named after the product ({@code openrig_core::android::documents}).
 *
 * <p>From Android 11, {@code Android/data/<package>} (where the app keeps its settings, setlists,
 * backups, exports and {@code crash.log}) is hidden from pickers and most Files apps. Through this
 * provider the user can open the app's own backups from any picker, copy files in and out, and
 * send the crash log.
 *
 * <p>The root folder and title come from the app ({@link #configure}, at every start) and are kept
 * in preferences: Android can start the provider in the app's process when another app's picker
 * opens, without the app running. Before the first start it shows nothing.
 *
 * <p>Document ids are {@code "openrig:" + path relative to the root}; every id is checked to stay
 * inside the root. Names starting with "." and in-progress files ({@code .tmp}, {@code .part}) are
 * hidden.
 */
public final class OpenRigDocuments extends DocumentsProvider {
    private static final String PREFS = "openrig.documents";
    private static final String KEY_ROOT = "root";
    private static final String KEY_TITLE = "title";
    /** The manifest's authority must be the package name plus this. */
    public static final String AUTHORITY_SUFFIX = ".openrig.documents";
    private static final String ROOT_ID = "openrig";
    private static final String ROOT_DOC = "openrig:";

    private static final String[] ROOT_PROJECTION = {
        Root.COLUMN_ROOT_ID, Root.COLUMN_DOCUMENT_ID, Root.COLUMN_TITLE, Root.COLUMN_FLAGS,
        Root.COLUMN_ICON, Root.COLUMN_AVAILABLE_BYTES,
    };
    private static final String[] DOC_PROJECTION = {
        Document.COLUMN_DOCUMENT_ID, Document.COLUMN_DISPLAY_NAME, Document.COLUMN_MIME_TYPE,
        Document.COLUMN_SIZE, Document.COLUMN_LAST_MODIFIED, Document.COLUMN_FLAGS,
    };

    // --- Called by the app (Rust) ------------------------------------------------------------

    /** The provider's authority, as the manifest declares it. */
    @SuppressWarnings("deprecation")
    public static String authority(Context c) {
        try {
            ProviderInfo pi = c.getPackageManager().getProviderInfo(new ComponentName(c, OpenRigDocuments.class), 0);
            if (pi.authority != null && !pi.authority.isEmpty()) return pi.authority.split(";")[0];
        } catch (Exception ignored) {
            // Not in the manifest: the documented authority, for messages.
        }
        return c.getPackageName() + AUTHORITY_SUFFIX;
    }

    /** Sets the folder shown and its title (the product name). Cheap when nothing changed. */
    public static void configure(Context c, String root, String title) {
        SharedPreferences p = c.getSharedPreferences(PREFS, Context.MODE_PRIVATE);
        if (root.equals(p.getString(KEY_ROOT, null)) && title.equals(p.getString(KEY_TITLE, null))) return;
        p.edit().putString(KEY_ROOT, root).putString(KEY_TITLE, title).apply();
        c.getContentResolver().notifyChange(DocumentsContract.buildRootsUri(authority(c)), null);
    }

    /**
     * Opens the Files app at {@code path} (inside the root). Returns at once: null when the request
     * is on its way, else why it can't be.
     */
    public static String openFolder(final Context c, String path) {
        String rootPath = c.getSharedPreferences(PREFS, Context.MODE_PRIVATE).getString(KEY_ROOT, null);
        if (rootPath == null) return "the app's files aren't set up yet";
        final String auth = authority(c);
        if (c.getPackageManager().resolveContentProvider(auth, 0) == null) {
            return "the app's manifest has no " + OpenRigDocuments.class.getName() + " provider (authority " + auth + ")";
        }
        String docId;
        try {
            docId = docIdFor(new File(rootPath).getCanonicalFile(), new File(path).getCanonicalFile());
        } catch (IOException e) {
            return e.getMessage();
        }
        if (docId == null) return path + " isn't inside the app's files";
        final Uri dir = DocumentsContract.buildDocumentUri(auth, docId);
        final Uri root = DocumentsContract.buildRootUri(auth, ROOT_ID);
        new Handler(Looper.getMainLooper()).post(() -> {
            // The Files app at the folder; else at the app's files; else the picker, as a browser.
            Intent view = new Intent(Intent.ACTION_VIEW).setDataAndType(dir, Document.MIME_TYPE_DIR)
                .addFlags(Intent.FLAG_GRANT_READ_URI_PERMISSION);
            if (OpenRigPlatform.start(c, view, "show folder")) return;
            Intent viewRoot = new Intent(Intent.ACTION_VIEW).setDataAndType(root, Root.MIME_TYPE_ITEM)
                .addFlags(Intent.FLAG_GRANT_READ_URI_PERMISSION);
            if (OpenRigPlatform.start(c, viewRoot, "show the app's files")) return;
            Intent browse = new Intent(Intent.ACTION_OPEN_DOCUMENT).addCategory(Intent.CATEGORY_OPENABLE).setType("*/*")
                .putExtra(DocumentsContract.EXTRA_INITIAL_URI, dir);
            OpenRigPlatform.start(c, browse, "browse the app's files");
        });
        return null;
    }

    // --- Ids and files -----------------------------------------------------------------------

    /** The id of {@code f} under {@code root} (both canonical), or null outside it. */
    private static String docIdFor(File root, File f) {
        String r = root.getPath(), p = f.getPath();
        if (p.equals(r)) return ROOT_DOC;
        if (!p.startsWith(r + File.separator)) return null;
        return ROOT_DOC + p.substring(r.length() + 1);
    }

    private File root() throws FileNotFoundException {
        Context c = getContext();
        String r = c == null ? null : c.getSharedPreferences(PREFS, Context.MODE_PRIVATE).getString(KEY_ROOT, null);
        if (r == null) throw new FileNotFoundException("not set up yet");
        File f = new File(r);
        if (!f.isDirectory() && !f.mkdirs()) throw new FileNotFoundException("can't create " + r);
        try {
            return f.getCanonicalFile();
        } catch (IOException e) {
            throw new FileNotFoundException(e.getMessage());
        }
    }

    private String title() {
        Context c = getContext();
        String t = c == null ? null : c.getSharedPreferences(PREFS, Context.MODE_PRIVATE).getString(KEY_TITLE, null);
        return t != null ? t : "OpenRig";
    }

    /** The file for {@code docId}, refusing anything outside the root. */
    private File fileFor(String docId) throws FileNotFoundException {
        if (docId == null || !docId.startsWith(ROOT_DOC)) throw new FileNotFoundException("unknown document " + docId);
        File root = root();
        String rel = docId.substring(ROOT_DOC.length());
        try {
            File f = rel.isEmpty() ? root : new File(root, rel).getCanonicalFile();
            if (docIdFor(root, f) == null) throw new FileNotFoundException("outside the app's files: " + docId);
            return f;
        } catch (IOException e) {
            throw new FileNotFoundException(e.getMessage());
        }
    }

    private String idOf(File f) throws FileNotFoundException {
        try {
            String id = docIdFor(root(), f.getCanonicalFile());
            if (id == null) throw new FileNotFoundException("outside the app's files");
            return id;
        } catch (IOException e) {
            throw new FileNotFoundException(e.getMessage());
        }
    }

    private static boolean visible(File f) {
        String n = f.getName();
        return !n.startsWith(".") && !n.endsWith(".tmp") && !n.endsWith(".part");
    }

    private static String mimeOf(File f) {
        if (f.isDirectory()) return Document.MIME_TYPE_DIR;
        String n = f.getName();
        int dot = n.lastIndexOf('.');
        if (dot >= 0) {
            String m = MimeTypeMap.getSingleton().getMimeTypeFromExtension(n.substring(dot + 1).toLowerCase());
            if (m != null) return m;
        }
        return "application/octet-stream";
    }

    private String authority() {
        return authority(getContext());
    }

    private void notifyChildren(File dir) {
        try {
            Uri u = DocumentsContract.buildChildDocumentsUri(authority(), idOf(dir));
            getContext().getContentResolver().notifyChange(u, null);
        } catch (FileNotFoundException ignored) {
        }
    }

    private void addRow(MatrixCursor c, File f, boolean isRoot) throws FileNotFoundException {
        int flags;
        if (f.isDirectory()) {
            flags = Document.FLAG_DIR_SUPPORTS_CREATE;
            if (!isRoot) flags |= Document.FLAG_SUPPORTS_DELETE | Document.FLAG_SUPPORTS_RENAME;
        } else {
            flags = Document.FLAG_SUPPORTS_WRITE | Document.FLAG_SUPPORTS_DELETE | Document.FLAG_SUPPORTS_RENAME;
        }
        MatrixCursor.RowBuilder row = c.newRow();
        row.add(Document.COLUMN_DOCUMENT_ID, idOf(f));
        row.add(Document.COLUMN_DISPLAY_NAME, isRoot ? title() : f.getName());
        row.add(Document.COLUMN_MIME_TYPE, mimeOf(f));
        row.add(Document.COLUMN_SIZE, f.isDirectory() ? null : f.length());
        row.add(Document.COLUMN_LAST_MODIFIED, f.lastModified());
        row.add(Document.COLUMN_FLAGS, flags);
    }

    // --- DocumentsProvider -------------------------------------------------------------------

    @Override
    public boolean onCreate() {
        return true;
    }

    @Override
    public Cursor queryRoots(String[] projection) {
        MatrixCursor c = new MatrixCursor(projection != null ? projection : ROOT_PROJECTION);
        try {
            File root = root();
            MatrixCursor.RowBuilder row = c.newRow();
            row.add(Root.COLUMN_ROOT_ID, ROOT_ID);
            row.add(Root.COLUMN_DOCUMENT_ID, ROOT_DOC);
            row.add(Root.COLUMN_TITLE, title());
            row.add(Root.COLUMN_FLAGS, Root.FLAG_SUPPORTS_CREATE | Root.FLAG_SUPPORTS_IS_CHILD | Root.FLAG_LOCAL_ONLY);
            row.add(Root.COLUMN_ICON, getContext().getApplicationInfo().icon);
            row.add(Root.COLUMN_AVAILABLE_BYTES, root.getUsableSpace());
        } catch (FileNotFoundException notSetUp) {
            // No root until the app has started once.
        }
        c.setNotificationUri(getContext().getContentResolver(), DocumentsContract.buildRootsUri(authority()));
        return c;
    }

    @Override
    public Cursor queryDocument(String documentId, String[] projection) throws FileNotFoundException {
        MatrixCursor c = new MatrixCursor(projection != null ? projection : DOC_PROJECTION);
        addRow(c, fileFor(documentId), ROOT_DOC.equals(documentId));
        return c;
    }

    @Override
    public Cursor queryChildDocuments(String parentDocumentId, String[] projection, String sortOrder) throws FileNotFoundException {
        MatrixCursor c = new MatrixCursor(projection != null ? projection : DOC_PROJECTION);
        File[] kids = fileFor(parentDocumentId).listFiles();
        if (kids != null) {
            for (File f : kids) {
                if (visible(f)) addRow(c, f, false);
            }
        }
        ContentResolver r = getContext().getContentResolver();
        c.setNotificationUri(r, DocumentsContract.buildChildDocumentsUri(authority(), parentDocumentId));
        return c;
    }

    @Override
    public ParcelFileDescriptor openDocument(String documentId, String mode, CancellationSignal signal) throws FileNotFoundException {
        final File f = fileFor(documentId);
        if (f.isDirectory()) throw new FileNotFoundException("a folder: " + documentId);
        int m = ParcelFileDescriptor.parseMode(mode);
        if (m == ParcelFileDescriptor.MODE_READ_ONLY) return ParcelFileDescriptor.open(f, m);
        try {
            // Tell open folder views when a written file is done.
            return ParcelFileDescriptor.open(f, m, new Handler(Looper.getMainLooper()), e -> notifyChildren(f.getParentFile()));
        } catch (IOException e) {
            throw new FileNotFoundException(e.getMessage());
        }
    }

    @Override
    public String createDocument(String parentDocumentId, String mimeType, String displayName) throws FileNotFoundException {
        File parent = fileFor(parentDocumentId);
        if (!parent.isDirectory()) throw new FileNotFoundException("not a folder: " + parentDocumentId);
        String name = OpenRigFiles.safeName(displayName == null ? "document" : displayName);
        File f = new File(parent, name);
        for (int n = 2; f.exists(); n++) {
            int dot = name.lastIndexOf('.');
            f = new File(parent, dot > 0 ? name.substring(0, dot) + " (" + n + ")" + name.substring(dot) : name + " (" + n + ")");
        }
        try {
            boolean ok = Document.MIME_TYPE_DIR.equals(mimeType) ? f.mkdir() : f.createNewFile();
            if (!ok) throw new FileNotFoundException("can't create " + f.getName());
        } catch (IOException e) {
            throw new FileNotFoundException(e.getMessage());
        }
        notifyChildren(parent);
        return idOf(f);
    }

    @Override
    public void deleteDocument(String documentId) throws FileNotFoundException {
        if (ROOT_DOC.equals(documentId)) throw new FileNotFoundException("the app's files can't be deleted as a whole");
        File f = fileFor(documentId);
        File parent = f.getParentFile();
        if (!deleteTree(f)) throw new FileNotFoundException("can't delete " + f.getName());
        notifyChildren(parent);
    }

    @Override
    public String renameDocument(String documentId, String displayName) throws FileNotFoundException {
        if (ROOT_DOC.equals(documentId)) throw new FileNotFoundException("the app's files can't be renamed");
        File f = fileFor(documentId);
        File to = new File(f.getParentFile(), OpenRigFiles.safeName(displayName));
        if (to.exists()) throw new FileNotFoundException(to.getName() + " already exists");
        if (!f.renameTo(to)) throw new FileNotFoundException("can't rename " + f.getName());
        notifyChildren(f.getParentFile());
        return idOf(to);
    }

    @Override
    public boolean isChildDocument(String parentDocumentId, String documentId) {
        try {
            String parent = fileFor(parentDocumentId).getPath();
            String child = fileFor(documentId).getPath();
            return child.startsWith(parent + File.separator);
        } catch (FileNotFoundException e) {
            return false;
        }
    }

    @Override
    public String getDocumentType(String documentId) throws FileNotFoundException {
        return mimeOf(fileFor(documentId));
    }

    private static boolean deleteTree(File f) {
        File[] kids = f.isDirectory() ? f.listFiles() : null;
        if (kids != null) {
            for (File k : kids) {
                if (!deleteTree(k)) return false;
            }
        }
        return f.delete();
    }
}
