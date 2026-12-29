package io.github.michaelmassoni.chainmail

import android.content.Context

/** See ffi/src/android.rs. */
object Native {
    init {
        System.loadLibrary("chainmail_ffi")
    }

    /** Must come before any other use of the mail core, and only once. */
    @JvmStatic
    external fun start(context: Context)
}
