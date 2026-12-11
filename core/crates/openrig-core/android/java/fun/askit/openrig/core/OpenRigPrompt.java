package fun.askit.openrig.core;

import android.app.Activity;
import android.app.AlertDialog;
import android.text.InputFilter;
import android.text.InputType;
import android.view.WindowManager;
import android.view.inputmethod.EditorInfo;
import android.widget.EditText;
import android.widget.FrameLayout;

/**
 * Android's own text prompt for openrig-core's {@code platform::prompt}: every keyboard, language
 * and input method works in it, unlike NativeActivity's key events. The answer goes to
 * {@link #nativePromptResult} (text, or null when cancelled). {@code kind}: 0 text, 1 a number
 * (signed, with decimals: the number pad).
 */
public final class OpenRigPrompt {
    static native void nativePromptResult(long id, String text);

    private OpenRigPrompt() {
    }

    static void show(final Activity a, final long id, final String title, final String initial, final String hint,
                     final boolean multiline, final int maxLength, final int kind) {
        a.runOnUiThread(() -> {
            final EditText field = new EditText(a);
            int type = kind == 1
                    ? InputType.TYPE_CLASS_NUMBER | InputType.TYPE_NUMBER_FLAG_DECIMAL | InputType.TYPE_NUMBER_FLAG_SIGNED
                    : InputType.TYPE_CLASS_TEXT | InputType.TYPE_TEXT_FLAG_CAP_SENTENCES;
            if (multiline && kind != 1) {
                field.setInputType(type | InputType.TYPE_TEXT_FLAG_MULTI_LINE);
                field.setMinLines(3);
                field.setMaxLines(8);
            } else {
                field.setSingleLine(true);
                field.setInputType(type);
                field.setImeOptions(EditorInfo.IME_ACTION_DONE);
                field.setSelectAllOnFocus(true);
            }
            if (maxLength > 0) field.setFilters(new InputFilter[] {new InputFilter.LengthFilter(maxLength)});
            field.setText(initial);
            field.setHint(hint);
            FrameLayout box = new FrameLayout(a);
            int pad = Math.round(20 * a.getResources().getDisplayMetrics().density);
            box.setPadding(pad, pad / 2, pad, 0);
            box.addView(field);
            final boolean[] answered = {false};
            final AlertDialog d = new AlertDialog.Builder(a, android.R.style.Theme_DeviceDefault_Dialog_Alert)
                    .setTitle(title)
                    .setView(box)
                    .setPositiveButton(android.R.string.ok, (dlg, w) -> {
                        answered[0] = true;
                        nativePromptResult(id, field.getText().toString());
                    })
                    .setNegativeButton(android.R.string.cancel, null)
                    .create();
            d.setOnDismissListener(dlg -> {
                if (!answered[0]) nativePromptResult(id, null);
            });
            if (!multiline) {
                field.setOnEditorActionListener((v, action, ev) -> {
                    if (action != EditorInfo.IME_ACTION_DONE) return false;
                    answered[0] = true;
                    nativePromptResult(id, field.getText().toString());
                    d.dismiss();
                    return true;
                });
            }
            if (d.getWindow() != null) d.getWindow().setSoftInputMode(WindowManager.LayoutParams.SOFT_INPUT_STATE_VISIBLE);
            d.show();
            field.requestFocus();
        });
    }
}
