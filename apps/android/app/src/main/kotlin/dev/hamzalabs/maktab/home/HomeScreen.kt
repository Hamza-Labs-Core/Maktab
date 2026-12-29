package dev.hamzalabs.maktab.home

import androidx.activity.compose.rememberLauncherForActivityResult
import androidx.activity.result.contract.ActivityResultContracts
import androidx.compose.foundation.Image
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.PaddingValues
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.Spacer
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.layout.width
import androidx.compose.foundation.lazy.grid.GridCells
import androidx.compose.foundation.lazy.grid.GridItemSpan
import androidx.compose.foundation.lazy.grid.LazyVerticalGrid
import androidx.compose.foundation.lazy.grid.items
import androidx.compose.material3.Card
import androidx.compose.material3.CardDefaults
import androidx.compose.material3.Icon
import androidx.compose.material3.LinearProgressIndicator
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.Scaffold
import androidx.compose.material3.SnackbarHost
import androidx.compose.material3.SnackbarHostState
import androidx.compose.material3.Text
import androidx.compose.material3.TopAppBar
import androidx.compose.material3.TopAppBarDefaults
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.remember
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.platform.testTag
import androidx.compose.ui.res.painterResource
import androidx.compose.ui.res.stringResource
import androidx.compose.ui.semantics.heading
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.dp
import dev.hamzalabs.maktab.AppModel
import dev.hamzalabs.maktab.R
import dev.hamzalabs.maktab.core.generated.SampleDocument
import dev.hamzalabs.maktab.ui.ToolButton
import dev.hamzalabs.maktab.ui.mark
import dev.hamzalabs.maktab.ui.words

@Composable
fun HomeScreen(model: AppModel, onSettings: () -> Unit) {
    val picker = rememberLauncherForActivityResult(ActivityResultContracts.OpenMultipleDocuments()) { uris ->
        if (uris.isNotEmpty()) model.openUris(uris.distinct())
    }
    val notes = remember { SnackbarHostState() }
    val context = LocalContext.current
    LaunchedEffect(model.failure) {
        model.failure?.let {
            notes.showSnackbar(context.getString(words(it)))
            model.failure = null
        }
    }
    Scaffold(
        topBar = {
            TopAppBar(
                title = {
                    Row(verticalAlignment = Alignment.CenterVertically) {
                        Image(painterResource(R.drawable.mark_maktab), null, Modifier.size(32.dp))
                        Spacer(Modifier.width(12.dp))
                        Text(stringResource(R.string.app_name), fontWeight = FontWeight.SemiBold)
                    }
                },
                actions = {
                    ToolButton(R.drawable.ic_language, R.string.language, Modifier.testTag("language")) {
                        model.settings.language = model.settings.language.other
                    }
                    ToolButton(R.drawable.ic_settings, R.string.settings, onClick = onSettings)
                },
                colors = TopAppBarDefaults.topAppBarColors(containerColor = MaterialTheme.colorScheme.background),
            )
        },
        snackbarHost = { SnackbarHost(notes) },
        containerColor = MaterialTheme.colorScheme.background,
    ) { inner ->
        LazyVerticalGrid(
            columns = GridCells.Adaptive(300.dp),
            modifier = Modifier.padding(inner),
            contentPadding = PaddingValues(start = 16.dp, end = 16.dp, top = 8.dp, bottom = 24.dp),
            horizontalArrangement = Arrangement.spacedBy(12.dp),
            verticalArrangement = Arrangement.spacedBy(12.dp),
        ) {
            if (model.opening) {
                item(span = { GridItemSpan(maxLineSpan) }) {
                    Column {
                        Text(stringResource(R.string.opening), style = MaterialTheme.typography.bodyMedium)
                        Spacer(Modifier.height(8.dp))
                        LinearProgressIndicator(Modifier.fillMaxWidth())
                    }
                }
            }
            item {
                // Diagrams and some mail attachments have no type of their own.
                ActionCard(R.drawable.ic_open, R.string.open_file, R.string.open_file_detail, true) {
                    picker.launch(arrayOf("*/*"))
                }
            }
            item { ActionCard(R.drawable.ic_scan, R.string.scan, R.string.scan_detail, false, model::startScan) }
            item(span = { GridItemSpan(maxLineSpan) }) {
                Text(
                    stringResource(R.string.samples),
                    Modifier.padding(top = 16.dp, start = 4.dp).semantics { heading() },
                    style = MaterialTheme.typography.titleMedium,
                    fontWeight = FontWeight.SemiBold,
                )
            }
            item(span = { GridItemSpan(maxLineSpan) }) {
                Column {
                    Text(stringResource(R.string.account_shared), style = MaterialTheme.typography.titleMedium)
                    if (model.signIn.signedIn) {
                        Row {
                            androidx.compose.material3.TextButton(onClick = model.signIn::reload) { Text(stringResource(R.string.refresh_drive)) }
                            androidx.compose.material3.TextButton(onClick = model.signIn::logout) { Text(stringResource(R.string.logout)) }
                        }
                        for (owned in listOf(true, false)) {
                            Text(stringResource(if (owned) R.string.by_me else R.string.with_me))
                            model.signIn.documents.filter { it.owned == owned }.forEach { doc ->
                                androidx.compose.material3.TextButton(onClick = { model.openShared(doc) }) { Text(doc.title) }
                            }
                        }
                    } else androidx.compose.material3.TextButton(onClick = onSettings) { Text(stringResource(R.string.sign_in)) }
                }
            }
            items(model.inbox, key = { it.first }) { item ->
                Card(onClick = { model.openInbox(item) }) {
                    Text(item.second.ifEmpty { stringResource(R.string.open_file) }, Modifier.padding(16.dp))
                }
            }
            items(model.samples, key = { it.engine.name }) { sample ->
                SampleCard(sample) { model.openSample(sample) }
            }
        }
    }
}

@Composable
private fun ActionCard(icon: Int, title: Int, detail: Int, first: Boolean, onClick: () -> Unit) {
    val colours = MaterialTheme.colorScheme
    Card(
        onClick,
        Modifier.fillMaxWidth(),
        shape = MaterialTheme.shapes.large,
        colors = if (first) {
            CardDefaults.cardColors(containerColor = colours.primaryContainer, contentColor = colours.onPrimaryContainer)
        } else {
            CardDefaults.cardColors(containerColor = colours.surfaceContainer, contentColor = colours.onSurface)
        },
    ) {
        Row(Modifier.padding(20.dp), verticalAlignment = Alignment.CenterVertically) {
            Icon(painterResource(icon), null, Modifier.size(28.dp))
            Spacer(Modifier.width(16.dp))
            Column {
                Text(stringResource(title), style = MaterialTheme.typography.titleMedium, fontWeight = FontWeight.SemiBold)
                Text(stringResource(detail), style = MaterialTheme.typography.bodyMedium)
            }
        }
    }
}

@Composable
private fun SampleCard(sample: SampleDocument, onClick: () -> Unit) {
    val colours = MaterialTheme.colorScheme
    Card(
        onClick,
        Modifier.fillMaxWidth().testTag("sample-${sample.engine.name}"),
        shape = MaterialTheme.shapes.medium,
        colors = CardDefaults.cardColors(containerColor = colours.surfaceContainerLow, contentColor = colours.onSurface),
    ) {
        Row(Modifier.padding(16.dp), verticalAlignment = Alignment.CenterVertically) {
            Image(painterResource(mark(sample.engine)), null, Modifier.size(44.dp))
            Spacer(Modifier.width(16.dp))
            Column {
                Text(sample.title, style = MaterialTheme.typography.titleMedium, maxLines = 1, overflow = TextOverflow.Ellipsis)
                Text(sample.detail, style = MaterialTheme.typography.bodyMedium, color = colours.onSurfaceVariant)
            }
        }
    }
}
