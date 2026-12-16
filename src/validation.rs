//! Проверка и нормализация входных данных (длины полей, e-mail, политика паролей).

use crate::error::AppError;

pub const MIN_PASSWORD_LEN: usize = 8;
const MAX_EMAIL_LEN: usize = 254;

/// Обрезает пробелы и проверяет длину строкового поля.
pub fn text(field: &str, value: &str, min: usize, max: usize) -> Result<String, AppError> {
    let trimmed = value.trim();
    let len = trimmed.chars().count();
    if len < min || len > max {
        return Err(AppError::Validation(format!(
            "поле «{field}» должно содержать от {min} до {max} символов"
        )));
    }
    Ok(trimmed.to_owned())
}

pub fn email(value: &str) -> Result<String, AppError> {
    let trimmed = value.trim().to_lowercase();
    let valid = trimmed.len() <= MAX_EMAIL_LEN
        && trimmed.split_once('@').is_some_and(|(local, domain)| {
            !local.is_empty()
                && domain.contains('.')
                && !domain.starts_with('.')
                && !domain.ends_with('.')
                && !trimmed.chars().any(char::is_whitespace)
        });
    if valid {
        Ok(trimmed)
    } else {
        Err(AppError::Validation("некорректный e-mail".into()))
    }
}

pub fn password(value: &str) -> Result<(), AppError> {
    let long_enough = value.chars().count() >= MIN_PASSWORD_LEN;
    let has_letter = value.chars().any(char::is_alphabetic);
    let has_digit = value.chars().any(|c| c.is_ascii_digit());
    if long_enough && has_letter && has_digit {
        Ok(())
    } else {
        Err(AppError::Validation(format!(
            "пароль должен быть не короче {MIN_PASSWORD_LEN} символов и содержать буквы и цифры"
        )))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn text_trims_and_checks_length() {
        assert_eq!(text("x", "  Привет ", 1, 10).unwrap(), "Привет");
        assert!(text("x", "   ", 1, 10).is_err());
        assert!(text("x", "абвгд", 1, 4).is_err());
    }

    #[test]
    fn email_is_normalized() {
        assert_eq!(email(" User@Example.COM ").unwrap(), "user@example.com");
    }

    #[test]
    fn invalid_emails_are_rejected() {
        for bad in ["", "user", "user@", "@x.ru", "a@b", "a@.ru", "a b@x.ru"] {
            assert!(email(bad).is_err(), "{bad} should be invalid");
        }
    }

    #[test]
    fn password_policy() {
        assert!(password("abc12345").is_ok());
        assert!(password("short1").is_err());
        assert!(password("onlyletters").is_err());
        assert!(password("12345678").is_err());
    }
}
