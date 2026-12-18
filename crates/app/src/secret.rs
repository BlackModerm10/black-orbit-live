//! Claves de emisión cifradas con DPAPI de Windows (SEG-01): solo este usuario en este PC puede leerlas.
//! Se guardan en `secrets/<nombre>.bin`, fuera del repositorio; en blackorbit.json solo queda `clave:<nombre>`.

use std::{fs, path::PathBuf};

use windows::Win32::{
    Foundation::{HLOCAL, LocalFree},
    Security::Cryptography::{CRYPT_INTEGER_BLOB, CRYPTPROTECT_UI_FORBIDDEN, CryptProtectData, CryptUnprotectData},
};

/// Liga el cifrado a esta app: otro programa del mismo usuario que llame a DPAPI sin esto no lo descifra.
// no cambiar con el nombre de la app: las claves ya guardadas se descifran con esto
const ENTROPY: &[u8] = b"multistream-app/clave-de-emision/v1";

fn path(name: &str) -> Result<PathBuf, String> {
    // el nombre acaba en una ruta: nada de «..» ni barras
    if name.is_empty() || !name.chars().all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_') {
        return Err(format!("nombre de clave no válido: «{name}» (letras, números, - y _)"));
    }
    Ok(PathBuf::from("secrets").join(format!("{name}.bin")))
}

fn blob(data: &[u8]) -> CRYPT_INTEGER_BLOB {
    CRYPT_INTEGER_BLOB { cbData: data.len() as u32, pbData: data.as_ptr() as *mut u8 }
}

/// Copia lo que devolvió DPAPI y libera su memoria.
fn take(out: CRYPT_INTEGER_BLOB) -> Vec<u8> {
    let v = unsafe { std::slice::from_raw_parts(out.pbData, out.cbData as usize) }.to_vec();
    unsafe { LocalFree(Some(HLOCAL(out.pbData as _))) };
    v
}

fn protect(data: &[u8]) -> Result<Vec<u8>, String> {
    let mut out = CRYPT_INTEGER_BLOB::default();
    unsafe { CryptProtectData(&blob(data), windows::core::w!("multistream"), Some(&blob(ENTROPY)), None, None, CRYPTPROTECT_UI_FORBIDDEN, &mut out) }.map_err(|e| format!("Windows no pudo cifrar la clave: {e}"))?;
    Ok(take(out))
}

fn unprotect(data: &[u8]) -> windows::core::Result<Vec<u8>> {
    let mut out = CRYPT_INTEGER_BLOB::default();
    unsafe { CryptUnprotectData(&blob(data), None, Some(&blob(ENTROPY)), None, None, CRYPTPROTECT_UI_FORBIDDEN, &mut out) }?;
    Ok(take(out))
}

const SEALED: &str = "dpapi:";

/// Un texto (p. ej. la URL de un panel web, que puede llevar un token) cifrado para guardarlo en un archivo
/// de texto: «dpapi:» y los bytes en hexadecimal. Si Windows no puede cifrar, queda en claro.
pub fn seal(text: &str) -> String {
    match protect(text.as_bytes()) {
        Ok(b) => SEALED.to_string() + &b.iter().map(|x| format!("{x:02x}")).collect::<String>(),
        Err(_) => text.to_string(),
    }
}

/// El texto de `seal`; uno guardado en claro (de antes) se devuelve tal cual. Vacío si no se puede descifrar.
pub fn unseal(s: &str) -> String {
    let Some(hex) = s.strip_prefix(SEALED) else { return s.to_string() };
    let bytes: Option<Vec<u8>> = (0..hex.len()).step_by(2).map(|i| hex.get(i..i + 2).and_then(|h| u8::from_str_radix(h, 16).ok())).collect();
    bytes.and_then(|b| unprotect(&b).ok()).and_then(|p| String::from_utf8(p).ok()).unwrap_or_default()
}

/// Si ya hay una clave guardada con ese nombre.
pub fn exists(name: &str) -> bool {
    path(name).is_ok_and(|p| p.is_file())
}

pub fn save(name: &str, url: &str) -> Result<(), String> {
    let p = path(name)?;
    let enc = protect(url.as_bytes())?;
    fs::create_dir_all("secrets").map_err(|e| format!("no se pudo crear la carpeta secrets: {e}"))?;
    fs::write(&p, enc).map_err(|e| format!("no se pudo guardar {}: {e}", p.display()))
}

pub fn load(name: &str) -> Result<String, String> {
    let p = path(name)?;
    let enc = fs::read(&p).map_err(|_| format!("no hay clave guardada para «{name}»: escríbela en el panel Destinos"))?;
    let plain = unprotect(&enc).map_err(|_| format!("la clave de «{name}» no se puede descifrar (¿otro usuario u otro PC?): escríbela de nuevo"))?;
    String::from_utf8(plain).map_err(|_| format!("la clave de «{name}» está dañada: escríbela de nuevo"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn round_trips_and_rejects_bad_names() {
        let url = "rtmp://127.0.0.1/live/prueba_123";
        save("test-roundtrip", url).unwrap();
        let raw = fs::read("secrets/test-roundtrip.bin").unwrap();
        assert!(!raw.windows(8).any(|w| w == b"prueba_1"), "el archivo no debe contener la clave en claro");
        assert_eq!(load("test-roundtrip").unwrap(), url);
        fs::remove_file("secrets/test-roundtrip.bin").unwrap();
        let _ = fs::remove_dir("secrets"); // solo si quedó vacía
        assert!(save("../fuera", url).is_err() && load("a/b").is_err());
    }

    #[test]
    fn seals_text_for_plain_files() {
        let url = "https://streamlabs.com/alert-box/v3/TOKEN123";
        let s = seal(url);
        assert!(s.starts_with("dpapi:") && !s.contains("TOKEN123"));
        assert_eq!(unseal(&s), url);
        assert_eq!(unseal(url), url, "lo guardado en claro antes se sigue leyendo");
        assert_eq!(unseal("dpapi:zz"), "");
    }
}
