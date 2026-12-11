package sh.zeron.android.core

/**
 * What a launch opens (Android's half of `AppModel.boot`'s `when`), as a
 * value: a phone has two ways in — a paired host, or the offline demo — and
 * the order between them is a rule, not an accident. There is no account
 * (ADR 0083).
 *
 * The rule that matters: **a paired host is preferred, and a host is only
 * ever dialled from the book.** The book's row is what carries the address
 * and the certificate pin; a `Credentials.Direct` on its own is a bearer with
 * nowhere to go, so it must never select a client (issue #436 phase 3 review:
 * a boot with the bearer but no host opened a non-direct shell against the
 * production edge and sent the host's bearer there).
 */
sealed interface BootTarget {
    /** `--es dev-user/--es dev-org`: a dev bearer, never persisted. */
    data class Dev(val userId: String, val orgId: String) : BootTarget

    /** The offline demo (and the UI tests on it). */
    data object Demo : BootTarget

    /** A host from the book: the only way a direct client is opened. */
    data class Host(val id: String) : BootTarget

    /** Nothing to open: the welcome page. */
    data object None : BootTarget

    companion object {
        /**
         * @param dev the launch argument's dev bearer, if any
         * @param demo `--ez demo`: the offline demo even over a stored account
         *   (screenshots and the UI tests ask for it explicitly)
         * @param routeDemo a `route` with nothing else to open (a rig's page)
         * @param hostId the book's active host, if one is paired
         */
        fun choose(
            dev: Pair<String, String>?,
            demo: Boolean,
            routeDemo: Boolean,
            hostId: String?,
        ): BootTarget = when {
            dev != null -> Dev(dev.first, dev.second)
            demo -> Demo
            // A route alone never displaces a paired host.
            routeDemo && hostId == null -> Demo
            // The host is the person's choice, and it is the only target that
            // can be dialled (its address and pin are the book's).
            hostId != null -> Host(hostId)
            else -> None
        }
    }
}
