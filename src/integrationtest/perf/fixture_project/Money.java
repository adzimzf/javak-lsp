package com.demo.ledger;

/** An amount in one currency, in hundredths. */
public final class Money implements Comparable<Money> {
    public static final Money ZERO = new Money(0, "EUR");

    private final long hundredths;
    private final String currency;

    public Money(long hundredths, String currency) {
        this.hundredths = hundredths;
        this.currency = currency;
    }

    /**
     * Makes an amount from whole units.
     *
     * @param units the whole units
     * @return the amount in euros
     */
    public static Money of(int units) {
        return new Money(units * 100L, "EUR");
    }

    /**
     * Makes an amount from whole units of a currency.
     *
     * @param units the whole units
     * @param currency the code of the currency
     * @return the amount
     */
    public static Money of(int units, String currency) {
        return new Money(units * 100L, currency);
    }

    public Money plus(Money other) {
        return new Money(hundredths + other.hundredths, currency);
    }

    public Money plus(long more) {
        return new Money(hundredths + more, currency);
    }

    public Money minus(Money other) {
        return new Money(hundredths - other.hundredths, currency);
    }

    public Money times(int factor) {
        return new Money(hundredths * factor, currency);
    }

    public Money negated() {
        return new Money(-hundredths, currency);
    }

    public boolean isZero() {
        return hundredths == 0;
    }

    public boolean isNegative() {
        return hundredths < 0;
    }

    public long hundredths() {
        return hundredths;
    }

    public String currency() {
        return currency;
    }

    @Override
    public int compareTo(Money other) {
        return Long.compare(hundredths, other.hundredths);
    }

    @Override
    public String toString() {
        return hundredths + " " + currency;
    }
}
