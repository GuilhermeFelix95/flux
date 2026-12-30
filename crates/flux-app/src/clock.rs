//! Relógio da interface: instante atual e horários no fuso do sistema.

use jiff::{Timestamp, tz::TimeZone};

/// Segundos desde 1970.
pub fn now() -> i64 {
    Timestamp::now().as_second()
}

/// Horário local de `seconds` no formato `strftime`; `None` fora do intervalo válido.
pub fn local(seconds: i64, format: &str) -> Option<String> {
    let at = Timestamp::from_second(seconds).ok()?;
    Some(
        at.to_zoned_datetime(TimeZone::system())
            .strftime(format)
            .to_string(),
    )
}

#[cfg(test)]
mod tests {
    use super::local;

    #[core::prelude::v1::test]
    fn formats_local_time_and_rejects_out_of_range() {
        // Meio-dia UTC de 15/06: o dia e o mês não mudam em fusos de até 11 h.
        let text = local(1_781_524_800, "%d/%m %H:%M").unwrap();
        assert!(text.starts_with("15/06 "), "{text}");
        assert_eq!(text.len(), "15/06 12:00".len());
        assert_eq!(local(i64::MAX, "%H:%M"), None);
    }
}
