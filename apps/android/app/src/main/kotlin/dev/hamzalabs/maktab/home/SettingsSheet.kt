package dev.hamzalabs.maktab.home

import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.navigationBarsPadding
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.verticalScroll
import androidx.compose.material3.Button
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.ModalBottomSheet
import androidx.compose.material3.OutlinedTextField
import androidx.compose.material3.SegmentedButton
import androidx.compose.material3.SegmentedButtonDefaults
import androidx.compose.material3.SingleChoiceSegmentedButtonRow
import androidx.compose.material3.Switch
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.saveable.rememberSaveable
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.res.stringResource
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.unit.dp
import androidx.fragment.app.FragmentActivity
import dev.hamzalabs.maktab.AppModel
import dev.hamzalabs.maktab.R
import dev.hamzalabs.maktab.auth.SignInState
import dev.hamzalabs.maktab.ui.Appearance
import dev.hamzalabs.maktab.ui.Language

@Composable
fun SettingsSheet(model: AppModel, activity: FragmentActivity, onClose: () -> Unit) = ModalBottomSheet(onClose) {
    val settings = model.settings
    Column(
        Modifier.verticalScroll(rememberScrollState()).padding(horizontal = 24.dp).navigationBarsPadding().padding(bottom = 24.dp),
        verticalArrangement = Arrangement.spacedBy(12.dp),
    ) {
        Title(R.string.language)
        // Each language is written in its own words, so everybody finds theirs.
        Choice(Language.entries, settings.language, { if (it == Language.ARABIC) "العربية" else "English" }) {
            settings.language = it
        }
        Title(R.string.theme)
        Choice(
            Appearance.entries,
            settings.appearance,
            {
                stringResource(
                    when (it) {
                        Appearance.SYSTEM -> R.string.theme_system
                        Appearance.LIGHT -> R.string.theme_light
                        Appearance.DARK -> R.string.theme_dark
                    },
                )
            },
        ) { settings.appearance = it }
        Row(verticalAlignment = Alignment.CenterVertically) {
            Column(Modifier.weight(1f).padding(end = 16.dp)) {
                Text(stringResource(R.string.hide_content), style = MaterialTheme.typography.bodyLarge)
                Text(
                    stringResource(R.string.hide_content_detail),
                    style = MaterialTheme.typography.bodyMedium,
                    color = MaterialTheme.colorScheme.onSurfaceVariant,
                )
            }
            Switch(settings.hideContent, { settings.hideContent = it })
        }
        Title(R.string.account)
        Account(model, activity)
    }
}

@Composable
private fun Account(model: AppModel, activity: FragmentActivity) {
    var organisation by rememberSaveable { mutableStateOf("") }
    var region by remember { mutableStateOf(model.settings.region) }
    Text(stringResource(R.string.region), style = MaterialTheme.typography.bodyMedium)
    Choice(
        listOf("me-ksa", "eu", "us"),
        region,
        {
            stringResource(
                when (it) {
                    "eu" -> R.string.region_eu
                    "us" -> R.string.region_us
                    else -> R.string.region_ksa
                },
            )
        },
    ) { region = it }
    OutlinedTextField(
        organisation,
        { organisation = it.trim().lowercase() },
        Modifier.fillMaxWidth(),
        label = { Text(stringResource(R.string.organisation)) },
        singleLine = true,
    )
    Button(
        { model.signIn.begin(activity, region, organisation) },
        Modifier.fillMaxWidth(),
        enabled = organisation.isNotEmpty() && model.signIn.state != SignInState.WORKING,
    ) { Text(stringResource(R.string.sign_in)) }
    val note = when (model.signIn.state) {
        SignInState.CLOSED -> R.string.sign_in_closed
        SignInState.CANCELLED -> R.string.sign_in_cancelled
        SignInState.OFFLINE -> R.string.error_offline
        SignInState.DONE -> R.string.sign_in_done
        SignInState.NONE, SignInState.WORKING -> null
    }
    note?.let { Text(stringResource(it), style = MaterialTheme.typography.bodyMedium) }
}

@Composable
private fun Title(name: Int) =
    Text(stringResource(name), style = MaterialTheme.typography.titleMedium, fontWeight = FontWeight.SemiBold)

@Composable
private fun <T> Choice(options: List<T>, chosen: T, name: @Composable (T) -> String, onChoose: (T) -> Unit) =
    SingleChoiceSegmentedButtonRow(Modifier.fillMaxWidth()) {
        options.forEachIndexed { index, option ->
            SegmentedButton(
                selected = option == chosen,
                onClick = { onChoose(option) },
                shape = SegmentedButtonDefaults.itemShape(index, options.size),
                label = { Text(name(option), maxLines = 1) },
            )
        }
    }
