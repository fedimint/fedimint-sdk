package org.fedimint.demo.ui.onboarding

import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNotNull
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Test

/** Pasting a phrase replaces every box and picks the box count, leaving nothing stale. */
class RestorePasteTest {
    private val twelve = (1..12).joinToString(" ") { "word$it" }

    @Test fun `a 12-word paste gives 12 boxes, even after choosing 24`() {
        val words = RestoreViewModel.pasted(twelve)!!
        assertEquals(12, words.size)
        assertEquals("word12", words.last())
    }

    @Test fun `a longer paste gives the next phrase length, the rest left empty`() {
        val words = RestoreViewModel.pasted("$twelve extra1 extra2")!!
        assertEquals(15, words.size)
        assertEquals("extra2", words[13])
        assertEquals("", words[14])
    }

    private val twentyFour = (1..24).joinToString(" ") { "word$it" }

    private val restored = mutableListOf<List<String>>()
    private val vm = RestoreViewModel { restored += it }

    @Test fun `24 words pasted into the first of 12 boxes keep all 24`() {
        assertEquals(12, vm.state.value.count)
        vm.onWordChange(0, twentyFour) // Android's own paste, into the focused box
        assertEquals(twentyFour.split(" "), vm.state.value.words)
        assertTrue(vm.state.value.complete)
    }

    @Test fun `Android's paste and the Paste button do the same`() {
        for (count in listOf(12, 15, 18, 21, 24)) {
            val phrase = (1..count).joinToString("\n") { "Word$it" }
            val typed = RestoreViewModel {}.also { it.onWordChange(3, phrase) }
            val button = RestoreViewModel {}.also { it.paste(phrase) }
            assertEquals(button.state.value, typed.state.value)
            assertEquals("a $count-word phrase fits its boxes", count, typed.state.value.count)
            assertTrue(typed.state.value.complete)
        }
    }

    @Test fun `more words than a phrase has change nothing`() {
        vm.paste(twelve)
        for (paste in listOf<(String) -> Unit>(vm::paste, { vm.onWordChange(0, it) })) {
            paste("$twentyFour extra")
            assertEquals(twelve.split(" "), vm.state.value.words)
            assertNotNull(vm.state.value.error)
        }
    }

    @Test fun `a few words fill from their box on, and never fall off the end`() {
        vm.onWordChange(9, "a b c")
        assertEquals(listOf("a", "b", "c"), vm.state.value.words.takeLast(3))
        val before = vm.state.value.words
        vm.onWordChange(10, "x y z")
        assertEquals(before, vm.state.value.words)
        assertNotNull(vm.state.value.error)
    }

    @Test fun `switching to 12 boxes doesn't cut a longer phrase short`() {
        vm.paste(twentyFour)
        vm.setCount(12)
        assertEquals(twentyFour.split(" "), vm.state.value.words)
        assertNotNull(vm.state.value.error)
    }

    @Test fun `an incomplete phrase isn't restored`() {
        vm.paste("$twelve extra")
        vm.restore()
        assertTrue(restored.isEmpty())
        assertFalse(vm.state.value.working)
    }

    @Test fun `words are lower-cased and blank pastes ignored`() {
        assertEquals("orbit", RestoreViewModel.pasted("  ORBIT\nmaple ")!!.first())
        assertNull(RestoreViewModel.pasted("   "))
    }
}
