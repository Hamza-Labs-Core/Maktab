package dev.hamzalabs.maktab.core

import android.graphics.Bitmap

/** The one way pixels come out of Rust: straight into the memory of a bitmap. */
object NativePixelBridge {
    const val OK = 0

    init {
        System.loadLibrary("maktab_mobile")
    }

    /**
     * Copy the tile of [ticket] into [bitmap] and give the tile back. A ticket works once, also
     * when the bitmap is refused. The bitmap must be mutable, ARGB_8888, exactly as large as the
     * tile, and not on the screen.
     */
    @JvmStatic
    external fun nativeCopyTile(session: Long, ticket: Long, bitmap: Bitmap): Int
}
