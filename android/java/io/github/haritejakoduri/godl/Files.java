package io.github.haritejakoduri.godl;

import android.content.ClipData;
import android.content.ComponentName;
import android.content.ContentProvider;
import android.content.ContentValues;
import android.content.Context;
import android.content.Intent;
import android.database.Cursor;
import android.database.MatrixCursor;
import android.net.Uri;
import android.os.ParcelFileDescriptor;
import android.provider.OpenableColumns;
import android.webkit.MimeTypeMap;
import java.io.File;
import java.io.FileNotFoundException;
import java.io.IOException;
import java.util.ArrayList;
import java.util.List;
import java.util.Locale;

/** Lets another app read what the user hands it, and nothing else: an address here is only good for whom it was given to. */
public final class Files extends ContentProvider {
    /** More than anyone means to share at once. */
    static final int MOST = 50;

    /** The file at a path, if it's one of those that were downloaded. Null for others: godl's own hold passwords and tokens. */
    static File at(String path) {
        try {
            File f = new File(String.valueOf(path)).getCanonicalFile();
            return f.getPath().startsWith("/storage/") && f.isFile() ? f : null;
        } catch (IOException e) {
            return null;
        }
    }

    static Uri address(Context c, File f) {
        return new Uri.Builder().scheme("content").authority(c.getPackageName() + ".files").path(f.getPath()).build();
    }

    /** The extensions of film and sound: the same as in src/kinds.rs. */
    private static final String FILM = " mkv mp4 m4v webm avi mov ts m2ts mpg mpeg wmv flv 3gp ogv vob divx xvid asf f4v m1v m2v mpe m2p m2t mts tp trp evo mk3d mxf rm rmvb ogm qt dv 3g2 3gpp wtv amv ";
    private static final String SOUND = " mp3 flac m4a m4b ogg opus oga wav aac wma aiff ape aif aifc mka weba m4r mp2 mpa ac3 eac3 ec3 dts dtshd thd mlp amr awb caf au w64 wv tta tak shn mpc spx dsf dff ra ";

    static String type(String name, String otherwise) {
        String ext = name.substring(name.lastIndexOf('.') + 1).toLowerCase(Locale.ROOT);
        String type = MimeTypeMap.getSingleton().getMimeTypeFromExtension(ext);
        // Android doesn't know all of them, or as something players don't look for.
        if (type == null || !type.startsWith("video/") && !type.startsWith("audio/")) {
            String all = FILM.contains(" " + ext + " ") ? "video/*" : SOUND.contains(" " + ext + " ") ? "audio/*" : null;
            type = all == null ? type : all;
        }
        return type == null ? otherwise : type;
    }

    /** Asks which app to share these with. */
    static Intent share(Context c, List<File> files) {
        ArrayList<Uri> all = new ArrayList<>();
        for (File f : files) {
            all.add(address(c, f));
        }
        Intent i;
        if (all.size() == 1) {
            i = new Intent(Intent.ACTION_SEND).setType(type(files.get(0).getName(), "*/*")).putExtra(Intent.EXTRA_STREAM, all.get(0));
        } else {
            i = new Intent(Intent.ACTION_SEND_MULTIPLE).setType(type(files)).putParcelableArrayListExtra(Intent.EXTRA_STREAM, all);
        }
        // What the other app may read is taken from this.
        ClipData may = ClipData.newRawUri(null, all.get(0));
        for (Uri u : all.subList(1, all.size())) {
            may.addItem(new ClipData.Item(u));
        }
        i.setClipData(may);
        // godl itself takes in links and torrents, but not to share them with itself.
        return Intent.createChooser(i.addFlags(Intent.FLAG_GRANT_READ_URI_PERMISSION), null)
                .putExtra(Intent.EXTRA_EXCLUDE_COMPONENTS, new ComponentName[] {new ComponentName(c, MainActivity.class)});
    }

    /** What several files are as one: "image/*" of photos, say. */
    private static String type(List<File> files) {
        String all = null;
        for (File f : files) {
            String kind = type(f.getName(), "*/*").replaceAll("/.*", "");
            if (all != null && !all.equals(kind)) {
                return "*/*";
            }
            all = kind;
        }
        return all + "/*";
    }

    @Override
    public boolean onCreate() {
        return true;
    }

    @Override
    public ParcelFileDescriptor openFile(Uri u, String mode) throws FileNotFoundException {
        File f = at(u.getPath());
        if (f == null || !"r".equals(mode)) {
            throw new FileNotFoundException(u.toString());
        }
        return ParcelFileDescriptor.open(f, ParcelFileDescriptor.MODE_READ_ONLY);
    }

    @Override
    public String getType(Uri u) {
        return type(String.valueOf(u.getPath()), "application/octet-stream");
    }

    @Override
    public Cursor query(Uri u, String[] wanted, String where, String[] with, String order) {
        File f = at(u.getPath());
        List<String> names = new ArrayList<>();
        List<Object> row = new ArrayList<>();
        for (String c : wanted == null ? new String[] {OpenableColumns.DISPLAY_NAME, OpenableColumns.SIZE} : wanted) {
            if (f != null && (OpenableColumns.DISPLAY_NAME.equals(c) || OpenableColumns.SIZE.equals(c))) {
                names.add(c);
                row.add(OpenableColumns.SIZE.equals(c) ? (Object) f.length() : f.getName());
            }
        }
        MatrixCursor found = new MatrixCursor(names.toArray(new String[0]), 1);
        if (f != null) {
            found.addRow(row);
        }
        return found;
    }

    @Override
    public Uri insert(Uri u, ContentValues v) {
        throw new UnsupportedOperationException();
    }

    @Override
    public int update(Uri u, ContentValues v, String where, String[] with) {
        throw new UnsupportedOperationException();
    }

    @Override
    public int delete(Uri u, String where, String[] with) {
        throw new UnsupportedOperationException();
    }
}
