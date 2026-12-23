package com.demo.ledger;

/** What an {@link Entry} is. */
public enum Kind {
    /** Starts an account. */
    OPENING,
    /** Ends an account. */
    CLOSING,
    /** Moves money between two accounts. */
    TRANSFER,
    /** A remark without an amount. */
    REMARK,
    /** The end of the journal. */
    END
}
