package com.demo.ledger

/** One line of a [Report]. */
data class Line(val account: Account, val total: Money, val note: String = "")

/** Adds up the journal, account by account. */
class Report(private val journal: Journal, private val title: String) {
    private var written = 0

    val accounts: List<Account>
        get() = journal.accounts()

    fun line(account: Account): Line = Line(account, account.balance())

    fun line(account: Account, note: String): Line = Line(account, account.balance(), note)

    fun total(accounts: List<Account>): Money {
        var sum = Money.ZERO
        for (account in accounts) {
            sum = sum.plus(account.balance())
        }
        return sum
    }

    fun write(name: String): String {
        val account = journal.account(name)
        val line = line(account, "$title: $name")
        written += 1
        // edit kotlin
        return line.account.name() + line.total.toString() + line.note
    }
}
