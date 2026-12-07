//! Personas del historial y del `.mailmap` para elegir co-autores.

use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, Ordering};

use freekraken_git::{GitError, Person, Result, take_co_authors};
use gix::bstr::{BStr, ByteSlice as _};

use crate::be;

/// Autores y co-autores de los últimos `limit` commits alcanzables desde
/// `tips`, más las identidades canónicas del `.mailmap`, sin la identidad
/// del usuario. Ordenados por número de commits y luego por nombre.
pub(crate) fn authors(
    repo: &gix::Repository,
    tips: Vec<gix::ObjectId>,
    limit: usize,
    cancel: &AtomicBool,
) -> Result<Vec<Person>> {
    let mailmap = repo.open_mailmap();
    let resolve = |name: &BStr, email: &BStr| -> Person {
        let signature = gix::actor::SignatureRef {
            name,
            email,
            time: "",
        };
        let resolved = mailmap.resolve(signature);
        Person::new(
            resolved.name.to_str_lossy().trim(),
            resolved.email.to_str_lossy().trim(),
        )
    };
    let mut seen: HashMap<String, (Person, usize)> = HashMap::new();
    let mut add = |person: Person, count: usize| {
        if person.name.is_empty() || !person.email.contains('@') {
            return;
        }
        seen.entry(person.email.to_lowercase())
            .and_modify(|(_, n)| *n += count)
            .or_insert((person, count));
    };

    if !tips.is_empty() {
        let walk = repo
            .rev_walk(tips)
            .sorting(gix::revision::walk::Sorting::BreadthFirst)
            .all()
            .map_err(be)?;
        for (ix, info) in walk.take(limit).enumerate() {
            if ix % 256 == 0 && cancel.load(Ordering::Relaxed) {
                return Err(GitError::Cancelled);
            }
            let commit = info.map_err(be)?.object().map_err(be)?;
            let decoded = commit.decode().map_err(be)?;
            let author = decoded.author().map_err(be)?;
            add(resolve(author.name, author.email), 1);
            let message = decoded.message.to_str_lossy();
            for person in take_co_authors(&message).1 {
                add(
                    resolve(
                        person.name.as_bytes().as_bstr(),
                        person.email.as_bytes().as_bstr(),
                    ),
                    1,
                );
            }
        }
    }
    for entry in mailmap.entries() {
        if let (Some(name), Some(email)) = (entry.new_name(), entry.new_email()) {
            add(
                Person::new(name.to_str_lossy().trim(), email.to_str_lossy().trim()),
                0,
            );
        }
    }

    if let Some(Ok(me)) = repo.committer() {
        let me = resolve(me.name, me.email);
        seen.remove(&me.email.to_lowercase());
    }
    let mut people: Vec<(Person, usize)> = seen.into_values().collect();
    people.sort_by(|(a, na), (b, nb)| {
        nb.cmp(na)
            .then_with(|| a.name.to_lowercase().cmp(&b.name.to_lowercase()))
    });
    Ok(people.into_iter().map(|(person, _)| person).collect())
}
