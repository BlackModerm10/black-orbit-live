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

/// Si ya hay una clave guardada con ese nombre.
pub fn exists(name: &str) -> bool {
    path(name).is_ok_and(|p| p.is_file())
}

pub fn save(name: &str, url: &str) -> Result<(), String> {
    let p = path(name)?;
    let mut out = CRYPT_INTEGER_BLOB::default();
    unsafe { CryptProtectData(&blob(url.as_bytes()), windows::core::w!("multistream"), Some(&blob(ENTROPY)), None, None, CRYPTPROTECT_UI_FORBIDDEN, &mut out) }.map_err(|e| format!("Windows no pudo cifrar la clave: {e}"))?;
    let enc = take(out);
    fs::create_dir_all("secrets").map_err(|e| format!("no se pudo crear la carpeta secrets: {e}"))?;
    fs::write(&p, enc).map_err(|e| format!("no se pudo guardar {}: {e}", p.display()))
}

pub fn load(name: &str) -> Result<String, String> {
    let p = path(name)?;
    let enc = fs::read(&p).map_err(|_| format!("no hay clave guardada para «{name}»: escríbela en el panel Destinos"))?;
    let mut out = CRYPT_INTEGER_BLOB::default();
    unsafe { CryptUnprotectData(&blob(&enc), None, Some(&blob(ENTROPY)), None, None, CRYPTPROTECT_UI_FORBIDDEN, &mut out) }
        .map_err(|_| format!("la clave de «{name}» no se puede descifrar (¿otro usuario u otro PC?): escríbela de nuevo"))?;
    String::from_utf8(take(out)).map_err(|_| format!("la clave de «{name}» está dañada: escríbela de nuevo"))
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
}
