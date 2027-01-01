package dev.hamzalabs.maktab

import androidx.compose.ui.semantics.SemanticsNode
import androidx.compose.ui.semantics.SemanticsProperties
import androidx.compose.ui.semantics.getOrNull
import androidx.compose.ui.test.assertIsDisplayed
import androidx.compose.ui.test.assertIsEnabled
import androidx.compose.ui.test.hasTestTag
import androidx.compose.ui.test.isRoot
import androidx.compose.ui.test.junit4.ComposeTestRule
import androidx.compose.ui.test.onNodeWithTag
import androidx.compose.ui.test.performClick
import dev.hamzalabs.maktab.viewer.ViewerModel

/** How far the edit sheet has come. */
internal enum class EditStage {
    /** The sheet was never seen. */
    UNOPENED,
    LOADING,
    /** The document has blocks, but none of them is on the screen. */
    UNSHOWN,
    READY,
    EMPTY,
    /** The screen shows a note, which is how a failed load ends. */
    REFUSED,
    /** The sheet was seen and has gone, and no note was seen. */
    CLOSED,
}

/**
 * Opens the edit sheet and says how far it came when no block is shown. It keeps only stages,
 * flags and counts, and never what a node says. They are collected while it waits, so telling
 * about a failure asks nothing of a screen that may be broken.
 */
internal class EditWatch(private val rule: ComposeTestRule, private val viewer: () -> ViewerModel?) {
    private val stages = linkedSetOf<EditStage>()
    private var stage = EditStage.UNOPENED
    private var looks = 0
    private var blocks = 0
    private var visible = 0
    private var windows = 0
    private var button = false
    private var document = false
    private var failed = false

    /** One real touch. */
    fun tap() {
        rule.onNodeWithTag("edit").assertIsDisplayed().assertIsEnabled().performClick()
    }

    /** Wait for a block on the screen. An empty document and a refusal end the wait at once. */
    fun awaitBlock(millis: Long = 60_000) {
        try {
            rule.waitUntil(millis) { look() in ENDS }
        } catch (failure: Throwable) {
            throw AssertionError(toString(), failure)
        }
        if (stage != EditStage.READY) throw AssertionError(toString())
    }

    /** Everything is read at once, so that the parts belong to the same moment. */
    fun look(): EditStage {
        val nodes = rule.onAllNodes(WANTED).fetchSemanticsNodes(atLeastOneRootRequired = false)
        val tagged = nodes.groupBy { it.config.getOrNull(SemanticsProperties.TestTag) }
        looks++
        windows = nodes.count { it.parent == null }
        blocks = tagged["block"].orEmpty().size
        visible = tagged["block"].orEmpty().count(::shown)
        button = tagged["edit"].orEmpty().any { shown(it) && SemanticsProperties.Disabled !in it.config }
        document = viewer() != null
        failed = viewer()?.failure != null
        stage = when {
            "note" in tagged -> EditStage.REFUSED
            "edit-loading" in tagged -> EditStage.LOADING
            "edit-empty" in tagged -> EditStage.EMPTY
            "edit-ready" in tagged -> if (visible > 0) EditStage.READY else EditStage.UNSHOWN
            stages.any { it != EditStage.UNOPENED } -> EditStage.CLOSED
            else -> EditStage.UNOPENED
        }
        stages += stage
        return stage
    }

    override fun toString() = "Edit sheet: stage=$stage seen=${stages.joinToString(">")} looks=$looks " +
        "blocks=$blocks visible=$visible windows=$windows button=$button document=$document failed=$failed"

    private fun shown(node: SemanticsNode) = node.boundsInWindow.let { it.width > 0 && it.height > 0 }

    private companion object {
        val ENDS = setOf(EditStage.READY, EditStage.EMPTY, EditStage.REFUSED)
        val WANTED = listOf("edit", "block", "note", "edit-loading", "edit-empty", "edit-ready")
            .fold(isRoot()) { all, tag -> all or hasTestTag(tag) }
    }
}
