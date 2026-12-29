package dev.hamzalabs.maktab

import android.app.Application
import dev.hamzalabs.maktab.core.MaktabCore

class MaktabApp : Application() {
    lateinit var settings: Settings
        private set
    lateinit var core: MaktabCore
        private set

    override fun onCreate() {
        super.onCreate()
        settings = Settings(this)
        // The region is fixed for the life of the process, as it is for the account.
        core = MaktabCore(this, settings.region)
    }

    override fun onTrimMemory(level: Int) {
        super.onTrimMemory(level)
        core.trim(level)
    }
}
