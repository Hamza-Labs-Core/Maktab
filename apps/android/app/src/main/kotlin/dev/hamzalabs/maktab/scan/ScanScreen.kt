package dev.hamzalabs.maktab.scan

import android.content.ActivityNotFoundException
import androidx.activity.compose.rememberLauncherForActivityResult
import androidx.activity.result.contract.ActivityResultContracts
import androidx.compose.foundation.Image
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.PaddingValues
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.aspectRatio
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.navigationBarsPadding
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.lazy.grid.GridCells
import androidx.compose.foundation.lazy.grid.LazyVerticalGrid
import androidx.compose.foundation.lazy.grid.itemsIndexed
import androidx.compose.material3.Button
import androidx.compose.material3.Card
import androidx.compose.material3.Icon
import androidx.compose.material3.LinearProgressIndicator
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.OutlinedButton
import androidx.compose.material3.Scaffold
import androidx.compose.material3.SnackbarHost
import androidx.compose.material3.SnackbarHostState
import androidx.compose.material3.Text
import androidx.compose.material3.TopAppBar
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.remember
import androidx.compose.runtime.rememberCoroutineScope
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.graphics.asImageBitmap
import androidx.compose.ui.layout.ContentScale
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.res.painterResource
import androidx.compose.ui.res.stringResource
import androidx.compose.ui.text.style.TextAlign
import androidx.compose.ui.unit.dp
import dev.hamzalabs.maktab.R
import dev.hamzalabs.maktab.ui.ToolButton
import dev.hamzalabs.maktab.ui.words
import kotlinx.coroutines.launch

@Composable
fun ScanScreen(model: ScanModel, onBack: () -> Unit, onDone: (String, String) -> Unit) {
    val context = LocalContext.current
    val scope = rememberCoroutineScope()
    val notes = remember { SnackbarHostState() }
    val camera = rememberLauncherForActivityResult(ActivityResultContracts.TakePicture()) { model.taken(context, it) }
    LaunchedEffect(Unit) { model.restore(context) }
    LaunchedEffect(model.refused, model.failure) {
        model.refused?.let { notes.showSnackbar(context.getString(R.string.scan_refused, it.toString())) }
        model.failure?.let { notes.showSnackbar(context.getString(words(it))) }
        model.refused = null
        model.failure = null
    }

    fun shoot() {
        try {
            camera.launch(model.next(context))
        } catch (_: ActivityNotFoundException) {
            scope.launch { notes.showSnackbar(context.getString(R.string.error_no_camera)) }
        }
    }

    Scaffold(
        topBar = {
            TopAppBar(
                title = { Text(stringResource(R.string.scan)) },
                navigationIcon = {
                    ToolButton(R.drawable.ic_back, R.string.back) {
                        model.clear(context)
                        onBack()
                    }
                },
            )
        },
        bottomBar = {
            Row(Modifier.navigationBarsPadding().padding(16.dp), horizontalArrangement = Arrangement.spacedBy(12.dp)) {
                val buttons = Modifier.weight(1f)
                if (model.pages.isEmpty()) {
                    Button(::shoot, buttons) { Text(stringResource(R.string.scan_add)) }
                } else {
                    OutlinedButton(::shoot, buttons, enabled = !model.working) { Text(stringResource(R.string.scan_add)) }
                    Button({ model.finish(context) { onDone(it.id, context.getString(R.string.scan)) } }, buttons, enabled = !model.working) {
                        Text(stringResource(R.string.scan_finish))
                    }
                }
            }
        },
        snackbarHost = { SnackbarHost(notes) },
    ) { inner ->
        Column(Modifier.padding(inner).fillMaxSize()) {
            if (model.working) LinearProgressIndicator(Modifier.fillMaxWidth())
            if (model.pages.isEmpty()) {
                Column(
                    Modifier.fillMaxSize().padding(32.dp),
                    verticalArrangement = Arrangement.spacedBy(12.dp, Alignment.CenterVertically),
                    horizontalAlignment = Alignment.CenterHorizontally,
                ) {
                    Icon(painterResource(R.drawable.ic_camera), null, Modifier.size(56.dp), tint = MaterialTheme.colorScheme.primary)
                    Text(stringResource(R.string.scan_first), style = MaterialTheme.typography.titleMedium)
                    Text(
                        stringResource(R.string.scan_first_detail),
                        textAlign = TextAlign.Center,
                        color = MaterialTheme.colorScheme.onSurfaceVariant,
                    )
                }
            } else {
                LazyVerticalGrid(
                    GridCells.Adaptive(150.dp),
                    contentPadding = PaddingValues(16.dp),
                    horizontalArrangement = Arrangement.spacedBy(12.dp),
                    verticalArrangement = Arrangement.spacedBy(12.dp),
                ) {
                    itemsIndexed(model.pages, key = { _, page -> page.name }) { index, page ->
                        Card {
                            page.preview?.let {
                                Image(it.asImageBitmap(), null, Modifier.fillMaxWidth().aspectRatio(0.75f), contentScale = ContentScale.Crop)
                            }
                            Row(Modifier.padding(start = 12.dp), verticalAlignment = Alignment.CenterVertically) {
                                Text(stringResource(R.string.scan_page, "${index + 1}"), Modifier.weight(1f))
                                ToolButton(R.drawable.ic_delete, R.string.scan_remove, enabled = !model.working) { model.remove(context, page) }
                            }
                        }
                    }
                }
            }
        }
    }
}
