package dev.hamzalabs.maktab.sign

import android.content.pm.PackageManager
import android.os.Build
import android.security.keystore.KeyGenParameterSpec
import android.security.keystore.KeyPermanentlyInvalidatedException
import android.security.keystore.KeyProperties
import android.security.keystore.StrongBoxUnavailableException
import androidx.biometric.BiometricManager
import androidx.biometric.BiometricManager.Authenticators.BIOMETRIC_STRONG
import androidx.biometric.BiometricPrompt
import androidx.core.content.ContextCompat
import androidx.fragment.app.FragmentActivity
import dev.hamzalabs.maktab.core.generated.MobileException
import kotlinx.coroutines.suspendCancellableCoroutine
import java.security.GeneralSecurityException
import java.security.KeyPairGenerator
import java.security.KeyStore
import java.security.PrivateKey
import java.security.Signature
import java.security.spec.ECGenParameterSpec
import kotlin.coroutines.resume
import kotlin.coroutines.resumeWithException

/** An approval: the signature, and the public key that checks it. */
class Approval(val signatureDer: ByteArray, val publicKey: ByteArray)

/**
 * The P-256 key that approves documents on this phone. It stays in the Keystore, and each
 * signature needs a new look at the fingerprint or the face of the person.
 */
class ApprovalKey(private val activity: FragmentActivity) {
    fun available(): Boolean =
        BiometricManager.from(activity).canAuthenticate(BIOMETRIC_STRONG) == BiometricManager.BIOMETRIC_SUCCESS

    /** Ask the person, then sign [message]. Only this message can be signed with the answer. */
    suspend fun sign(message: ByteArray, title: String, cancel: String): Approval {
        val signature = try {
            ready()
        } catch (_: GeneralSecurityException) {
            throw MobileException.KeyLocked()
        }
        val allowed = ask(signature, title, cancel)
        val der = try {
            allowed.update(message)
            allowed.sign()
        } catch (_: GeneralSecurityException) {
            throw MobileException.KeyLocked()
        }
        return Approval(der, store().getCertificate(ALIAS).publicKey.encoded)
    }

    private fun ready(): Signature {
        val key = store().getKey(ALIAS, null) as? PrivateKey ?: create()
        return try {
            Signature.getInstance(ALGORITHM).apply { initSign(key) }
        } catch (_: KeyPermanentlyInvalidatedException) {
            // Another finger was added to the phone, so the old key is gone for good.
            store().deleteEntry(ALIAS)
            Signature.getInstance(ALGORITHM).apply { initSign(create()) }
        }
    }

    private fun create(): PrivateKey {
        val secure = Build.VERSION.SDK_INT >= Build.VERSION_CODES.P &&
            activity.packageManager.hasSystemFeature(PackageManager.FEATURE_STRONGBOX_KEYSTORE)
        return try {
            generate(secure)
        } catch (_: StrongBoxUnavailableException) {
            generate(false)
        }
    }

    private fun generate(strongBox: Boolean): PrivateKey {
        val spec = KeyGenParameterSpec.Builder(ALIAS, KeyProperties.PURPOSE_SIGN)
            .setAlgorithmParameterSpec(ECGenParameterSpec("secp256r1"))
            .setDigests(KeyProperties.DIGEST_SHA256)
            .setUserAuthenticationRequired(true)
            .setInvalidatedByBiometricEnrollment(true)
            .setIsStrongBoxBacked(strongBox)
            .apply {
                if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.R) {
                    setUserAuthenticationParameters(0, KeyProperties.AUTH_BIOMETRIC_STRONG)
                }
            }
            .build()
        return KeyPairGenerator.getInstance(KeyProperties.KEY_ALGORITHM_EC, STORE).run {
            initialize(spec)
            generateKeyPair().private
        }
    }

    private suspend fun ask(signature: Signature, title: String, cancel: String): Signature =
        suspendCancellableCoroutine { waiting ->
            val prompt = BiometricPrompt(
                activity,
                ContextCompat.getMainExecutor(activity),
                object : BiometricPrompt.AuthenticationCallback() {
                    override fun onAuthenticationSucceeded(result: BiometricPrompt.AuthenticationResult) {
                        val allowed = result.cryptoObject?.signature
                        if (allowed != null) waiting.resume(allowed)
                        else waiting.resumeWithException(MobileException.KeyLocked())
                    }

                    override fun onAuthenticationError(code: Int, message: CharSequence) {
                        if (waiting.isActive) waiting.resumeWithException(MobileException.Cancelled())
                    }
                },
            )
            waiting.invokeOnCancellation { prompt.cancelAuthentication() }
            val info = BiometricPrompt.PromptInfo.Builder()
                .setTitle(title)
                .setNegativeButtonText(cancel)
                .setAllowedAuthenticators(BIOMETRIC_STRONG)
                .build()
            prompt.authenticate(info, BiometricPrompt.CryptoObject(signature))
        }

    private fun store() = KeyStore.getInstance(STORE).apply { load(null) }

    private companion object {
        const val STORE = "AndroidKeyStore"
        const val ALIAS = "maktab.approval"
        const val ALGORITHM = "SHA256withECDSA"
    }
}
