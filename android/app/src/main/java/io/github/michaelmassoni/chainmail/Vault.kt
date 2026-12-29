package io.github.michaelmassoni.chainmail

import android.accounts.Account
import android.content.Context
import android.security.keystore.KeyGenParameterSpec
import android.security.keystore.KeyProperties
import android.util.Base64
import com.google.android.gms.auth.api.identity.AuthorizationRequest
import com.google.android.gms.auth.api.identity.ClearTokenRequest
import com.google.android.gms.auth.api.identity.Identity
import com.google.android.gms.common.api.Scope
import com.google.android.gms.tasks.Tasks
import java.security.KeyStore
import java.util.concurrent.TimeUnit
import javax.crypto.Cipher
import javax.crypto.KeyGenerator
import javax.crypto.SecretKey
import javax.crypto.spec.GCMParameterSpec
import uniffi.chainmail_ffi.Secrets
import uniffi.chainmail_ffi.Unavailable

/**
 * Passwords, encrypted with a key that never leaves Android's Keystore. Google sign-ins aren't
 * kept at all: Google Play services holds those and hands out short-lived tokens.
 */
class Vault(private val context: Context) : Secrets {
    private val saved = context.getSharedPreferences("secrets", Context.MODE_PRIVATE)

    override fun save(key: String, secret: String) = guarded {
        val cipher = Cipher.getInstance(CIPHER)
        cipher.init(Cipher.ENCRYPT_MODE, master())
        cipher.updateAAD(key.toByteArray())
        val sealed = cipher.iv + cipher.doFinal(secret.toByteArray())
        val text = Base64.encodeToString(sealed, Base64.NO_WRAP)
        check(saved.edit().putString(key, text).commit()) { "it couldn't be written" }
    }

    override fun load(key: String): String? = guarded {
        val sealed = saved.getString(key, null)?.let { Base64.decode(it, Base64.NO_WRAP) }
            ?: return@guarded null
        val cipher = Cipher.getInstance(CIPHER)
        cipher.init(Cipher.DECRYPT_MODE, master(), GCMParameterSpec(128, sealed, 0, IV))
        cipher.updateAAD(key.toByteArray())
        String(cipher.doFinal(sealed, IV, sealed.size - IV))
    }

    override fun forget(key: String) = guarded {
        check(saved.edit().remove(key).commit()) { "it couldn't be written" }
    }

    override fun googleToken(address: String, rejected: String?): String = guarded {
        val client = Identity.getAuthorizationClient(context)
        if (rejected != null) {
            val old = ClearTokenRequest.builder().setToken(rejected).build()
            Tasks.await(client.clearToken(old), 30, TimeUnit.SECONDS)
        }
        val result = Tasks.await(client.authorize(mailAccess(address)), 30, TimeUnit.SECONDS)
        // It wants to show something, so only the user can go on.
        if (result.hasResolution()) throw Unavailable.SignInNeeded()
        result.accessToken ?: throw Unavailable.SignInNeeded()
    }

    private fun <T> guarded(work: () -> T): T = try {
        work()
    } catch (e: Unavailable) {
        throw e
    } catch (e: Exception) {
        throw Unavailable.Later((e.cause ?: e).message ?: e.javaClass.simpleName)
    }

    private fun master(): SecretKey {
        val store = KeyStore.getInstance(STORE).apply { load(null) }
        (store.getKey(ALIAS, null) as SecretKey?)?.let { return it }
        val purposes = KeyProperties.PURPOSE_ENCRYPT or KeyProperties.PURPOSE_DECRYPT
        val spec = KeyGenParameterSpec.Builder(ALIAS, purposes)
            .setBlockModes(KeyProperties.BLOCK_MODE_GCM)
            .setEncryptionPaddings(KeyProperties.ENCRYPTION_PADDING_NONE)
            .setKeySize(256)
            .build()
        return KeyGenerator.getInstance(KeyProperties.KEY_ALGORITHM_AES, STORE)
            .apply { init(spec) }
            .generateKey()
    }

    companion object {
        private const val STORE = "AndroidKeyStore"
        private const val ALIAS = "chainmail"
        private const val CIPHER = "AES/GCM/NoPadding"
        private const val IV = 12

        /** Asks Google for access to one account's mail. */
        fun mailAccess(address: String): AuthorizationRequest = AuthorizationRequest.builder()
            .setRequestedScopes(listOf(Scope("https://mail.google.com/")))
            .setAccount(Account(address, "com.google"))
            .build()
    }
}
