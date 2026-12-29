package dev.hamzalabs.maktab.sign

import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.Spacer
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.navigationBarsPadding
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.layout.width
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.verticalScroll
import androidx.compose.material3.Button
import androidx.compose.material3.Card
import androidx.compose.material3.CardDefaults
import androidx.compose.material3.HorizontalDivider
import androidx.compose.material3.Icon
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.Surface
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.rememberCoroutineScope
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.platform.LocalConfiguration
import androidx.compose.ui.platform.testTag
import androidx.compose.ui.res.painterResource
import androidx.compose.ui.res.stringResource
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.unit.dp
import androidx.fragment.app.FragmentActivity
import dev.hamzalabs.maktab.R
import dev.hamzalabs.maktab.core.generated.ApprovalRequest
import dev.hamzalabs.maktab.core.generated.MobileException
import dev.hamzalabs.maktab.core.generated.SignatureState
import dev.hamzalabs.maktab.core.generated.SignatureSummary
import dev.hamzalabs.maktab.core.generated.checkApproval
import dev.hamzalabs.maktab.ui.LocalDark
import dev.hamzalabs.maktab.ui.LocalRegion
import dev.hamzalabs.maktab.ui.words
import dev.hamzalabs.maktab.ui.Sheet
import dev.hamzalabs.maktab.viewer.ViewerModel
import kotlinx.coroutines.launch
import java.security.SecureRandom
import java.util.UUID

/** The state of all signatures together, as the core names it in both languages. */
@Composable
fun SignatureBadge(summary: SignatureSummary, onClick: () -> Unit) {
    val (ground, ink) = colours(summary.state)
    val arabic = LocalConfiguration.current.locales[0].language == "ar"
    Surface(onClick, Modifier.testTag("signature"), shape = MaterialTheme.shapes.small, color = ground, contentColor = ink) {
        Row(Modifier.padding(10.dp, 8.dp), verticalAlignment = Alignment.CenterVertically) {
            Icon(painterResource(R.drawable.ic_seal), null, Modifier.size(18.dp))
            Spacer(Modifier.width(6.dp))
            Text(if (arabic) summary.labelAr else summary.labelEn, style = MaterialTheme.typography.labelLarge)
        }
    }
}

@Composable
private fun colours(state: SignatureState): Pair<Color, Color> {
    val dark = LocalDark.current
    return when (state) {
        SignatureState.VERIFIED ->
            if (dark) Color(0xFF14432E) to Color(0xFFB9F2D3) else Color(0xFFD9F5E5) to Color(0xFF0B4A2B)
        SignatureState.SIGNED ->
            if (dark) Color(0xFF3B2A63) to Color(0xFFE3D6FD) else Color(0xFFEDE4FD) to Color(0xFF3B1382)
        SignatureState.MODIFIED -> MaterialTheme.colorScheme.errorContainer to MaterialTheme.colorScheme.onErrorContainer
        SignatureState.UNAVAILABLE ->
            if (dark) Color(0xFF4A3510) to Color(0xFFFCE3B0) else Color(0xFFFDF0D5) to Color(0xFF5C3D05)
        SignatureState.UNSIGNED ->
            MaterialTheme.colorScheme.secondaryContainer to MaterialTheme.colorScheme.onSecondaryContainer
    }
}

@Composable
fun SignSheet(model: ViewerModel, activity: FragmentActivity, onClose: () -> Unit) = Sheet(onClose) {
    val summary = model.signatures ?: return@Sheet
    Column(
        Modifier.verticalScroll(rememberScrollState()).padding(horizontal = 24.dp).navigationBarsPadding().padding(bottom = 24.dp),
        verticalArrangement = Arrangement.spacedBy(14.dp),
    ) {
        Text(stringResource(R.string.signatures), style = MaterialTheme.typography.titleLarge, fontWeight = FontWeight.SemiBold)
        Text(stringResource(detail(summary.state)), style = MaterialTheme.typography.bodyLarge)
        summary.signatures.forEachIndexed { index, signature ->
            val (ground, ink) = colours(signature.state)
            Card(
                Modifier.fillMaxWidth(),
                colors = CardDefaults.cardColors(containerColor = ground, contentColor = ink),
            ) {
                Column(Modifier.padding(16.dp)) {
                    Text(stringResource(R.string.sign_revision, "${index + 1}"), style = MaterialTheme.typography.titleMedium)
                    Text(stringResource(detail(signature.state)))
                    if (signature.timestamp) Text(stringResource(R.string.sign_timestamp))
                    val covers = if (signature.coversWholeDocument) R.string.sign_covers else R.string.sign_covers_part
                    Text(stringResource(covers))
                }
            }
        }
        HorizontalDivider()
        ApproveHere(model, activity)
    }
}

private fun detail(state: SignatureState): Int = when (state) {
    SignatureState.VERIFIED -> R.string.sign_verified_detail
    SignatureState.SIGNED -> R.string.sign_signed_detail
    SignatureState.MODIFIED -> R.string.sign_modified_detail
    SignatureState.UNAVAILABLE -> R.string.sign_unavailable_detail
    SignatureState.UNSIGNED -> R.string.sign_none
}

/**
 * Bind a regional challenge to the file on screen before prompting. A standalone
 * PDF uses a local challenge and never calls the approval service.
 */
@Composable
private fun ApproveHere(model: ViewerModel, activity: FragmentActivity) {
    val scope = rememberCoroutineScope()
    val key = remember(activity) { ApprovalKey(activity) }
    var note by remember { mutableStateOf<Int?>(null) }
    val prompt = stringResource(R.string.approve_prompt)
    val close = stringResource(R.string.close)
    val region = LocalRegion.current

    val envelope = model.shared?.envelope
    var working by remember { mutableStateOf(false) }
    Text(stringResource(if (envelope == null) R.string.self_check else R.string.approve_live), style = MaterialTheme.typography.titleMedium, fontWeight = FontWeight.SemiBold)
    if (envelope == null) Text(stringResource(R.string.approve_detail), color = MaterialTheme.colorScheme.onSurfaceVariant)
    Button({
        if (!key.available()) {
            note = R.string.approve_unavailable
        } else scope.launch {
            working = true
            note = try {
                val request = if (envelope != null) {
                    val account = model.account ?: throw MobileException.KeyLocked()
                    val body = account.resource("/v1/sign/envelopes/$envelope/challenge")
                    dev.hamzalabs.maktab.core.generated.decodeApproval(body, envelope, region, ViewerModel.now())
                } else ApprovalRequest(
                    envelopeId = UUID.randomUUID().toString(),
                    recipientId = UUID.randomUUID().toString(),
                    revision = 1u,
                    documentSha256 = model.withSession { it.fingerprint() },
                    nonce = ByteArray(32).also(SecureRandom()::nextBytes),
                    region = region,
                    expiresUnix = ViewerModel.now() + 300u,
                )
                val message = model.withSession { it.prepareApproval(request, ViewerModel.now()) }
                val approval = key.sign(message, prompt, close)
                checkApproval(request, ViewerModel.now(), approval.publicKey, approval.signatureDer)
                if (envelope == null) R.string.approve_done else {
                    val proof = dev.hamzalabs.maktab.core.generated.approvalSubmission(
                        request, ViewerModel.now(), approval.publicKey, approval.signatureDer,
                    )
                    val account = model.account ?: throw MobileException.KeyLocked()
                    account.resource("/v1/sign/envelopes/$envelope/approve", proof.body, proof.idempotency)
                    R.string.approved_live
                }
            } catch (_: MobileException.Cancelled) {
                null
            } catch (error: MobileException) {
                words(ViewerModel.code(error))
            } catch (_: Exception) {
                R.string.approve_unavailable
            } finally {
                working = false
            }
        }
    }, enabled = !working) { Text(stringResource(if (envelope == null) R.string.approve_action else R.string.approve_live)) }
    note?.let { Text(stringResource(it), style = MaterialTheme.typography.bodyLarge) }
}
