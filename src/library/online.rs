//! Asking what a film or a series is and looks like: TVmaze for series, and
//! TMDB for films with a key of the user's own. Only done if the user agreed
//! that the names of what's here are sent there.

use std::time::Duration;

use anyhow::{Context, Result, bail};
use serde::{Deserialize, Serialize, de::DeserializeOwned};

use super::names::key;
use crate::{httpx, store::nullable};

/// TVmaze allows 20 questions in 10 seconds, TMDB more.
pub const BETWEEN: Duration = Duration::from_millis(700);
const TAKES: Duration = Duration::from_secs(15);
const LARGEST: usize = 2 << 20;

/// Where they are, which tests change.
#[derive(Clone)]
pub struct Services {
    pub series: String,
    pub films: String,
    pub posters: String,
}

impl Default for Services {
    fn default() -> Self {
        Self {
            series: "https://api.tvmaze.com".into(),
            films: "https://api.themoviedb.org/3".into(),
            posters: "https://image.tmdb.org/t/p/w342".into(),
        }
    }
}

/// What a service said, as it's kept.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Found {
    pub title: String,
    pub year: i64,
    /// Its picture's address there.
    pub picture: String,
    /// Its page there.
    pub link: String,
    /// Season, episode, and what that's called.
    pub episodes: Vec<(i64, i64, String)>,
}

/// What the page is told of that.
#[derive(Clone, Debug, Default, PartialEq, Serialize)]
pub struct Shown {
    pub title: String,
    /// The name to ask godl for its picture by, if there's one.
    #[serde(skip_serializing_if = "String::is_empty")]
    pub picture: String,
    pub link: String,
}

#[derive(Deserialize)]
struct Hit {
    show: Show,
}

#[derive(Default, Deserialize)]
#[serde(default)]
struct Show {
    id: i64,
    #[serde(deserialize_with = "nullable")]
    name: String,
    #[serde(deserialize_with = "nullable")]
    url: String,
    #[serde(deserialize_with = "nullable")]
    premiered: String,
    #[serde(deserialize_with = "nullable")]
    image: Image,
}

#[derive(Default, Deserialize)]
#[serde(default)]
struct Image {
    #[serde(deserialize_with = "nullable")]
    medium: String,
}

#[derive(Default, Deserialize)]
#[serde(default)]
struct Episode {
    #[serde(deserialize_with = "nullable")]
    season: i64,
    #[serde(deserialize_with = "nullable")]
    number: i64,
    #[serde(deserialize_with = "nullable")]
    name: String,
}

#[derive(Default, Deserialize)]
#[serde(default)]
struct Films {
    results: Vec<Film>,
}

#[derive(Default, Deserialize)]
#[serde(default)]
struct Film {
    id: i64,
    #[serde(deserialize_with = "nullable")]
    title: String,
    #[serde(deserialize_with = "nullable")]
    original_title: String,
    #[serde(deserialize_with = "nullable")]
    release_date: String,
    #[serde(deserialize_with = "nullable")]
    poster_path: String,
}

fn year(date: &str) -> i64 {
    date.get(..4).and_then(|y| y.parse().ok()).unwrap_or(0)
}

/// Which of those is meant: it's called the same, and if the year is known
/// it's of about that.
fn best<T>(all: Vec<T>, title: &str, of: i64, said: impl Fn(&T) -> (Vec<&str>, i64)) -> Option<T> {
    let fits = |t: &T| {
        let (names, y) = said(t);
        names.iter().any(|n| key(n) == key(title)) && (of == 0 || y == 0 || (y - of).abs() <= 1)
    };
    let at = all.iter().position(|t| fits(t) && of > 0 && said(t).1 == of).or_else(|| all.iter().position(fits))?;
    all.into_iter().nth(at)
}

async fn ask<T: DeserializeOwned>(url: &str, query: &[(&str, &str)], bearer: Option<&str>) -> Result<T> {
    let mut r = httpx::client(TAKES)?.get(url).query(query);
    if let Some(b) = bearer {
        r = r.bearer_auth(b);
    }
    let r = r.send().await.map_err(httpx::plain)?;
    if !r.status().is_success() {
        return Err(httpx::refused(r.status()));
    }
    r.json().await.map_err(httpx::plain).context("reading the answer")
}

impl Services {
    pub async fn series(&self, title: &str, of: i64) -> Result<Option<Found>> {
        let hits: Vec<Hit> = ask(&format!("{}/search/shows", self.series), &[("q", title)], None).await?;
        let Some(h) = best(hits, title, of, |h| (vec![&h.show.name], year(&h.show.premiered))) else { return Ok(None) };
        let s = h.show;
        tokio::time::sleep(BETWEEN).await;
        let all: Vec<Episode> = ask(&format!("{}/shows/{}/episodes", self.series, s.id), &[], None).await.unwrap_or_default();
        let episodes = all.into_iter().filter(|e| e.number > 0).map(|e| (e.season, e.number, e.name)).collect();
        Ok(Some(Found { year: year(&s.premiered), title: s.name, picture: s.image.medium, link: s.url, episodes }))
    }

    /// `api_key` may be either of the two that TMDB gives everyone.
    pub async fn film(&self, title: &str, of: i64, api_key: &str) -> Result<Option<Found>> {
        let of_ = of.to_string();
        let mut query = vec![("query", title)];
        let long = api_key.contains('.');
        if !long {
            query.push(("api_key", api_key));
        }
        if of > 0 {
            query.push(("year", &of_));
        }
        let r: Films = ask(&format!("{}/search/movie", self.films), &query, long.then_some(api_key)).await?;
        let found = best(r.results, title, of, |f| (vec![&f.title, &f.original_title], year(&f.release_date)));
        Ok(found.map(|f| Found {
            year: year(&f.release_date),
            title: f.title,
            picture: if f.poster_path.is_empty() { String::new() } else { format!("{}{}", self.posters, f.poster_path) },
            link: format!("https://www.themoviedb.org/movie/{}", f.id),
            episodes: vec![],
        }))
    }

    pub async fn picture(&self, url: &str) -> Result<Vec<u8>> {
        // What was asked for may lead anywhere.
        let mut r = httpx::get_from(url, url, cfg!(test)).await?;
        if !r.status().is_success() {
            return Err(httpx::refused(r.status()));
        }
        let mut data = vec![];
        while let Some(more) = tokio::time::timeout(TAKES, r.chunk()).await.context("it takes too long")?.map_err(httpx::plain)? {
            data.extend_from_slice(&more);
            if data.len() > LARGEST {
                bail!("it’s too large");
            }
        }
        Ok(data)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testutil::{Reply, serve};

    #[tokio::test]
    async fn asks_for_series_and_films() {
        let srv = serve(|r| match r.path.as_str() {
            "/search/shows" if r.query.contains("harbour") => Reply::ok(
                r#"[{"score":9,"show":{"id":1,"name":"Harbour","premiered":"2001-01-01","image":null}},
                    {"score":8,"show":{"id":7,"name":"Harbour Lights","url":"https://www.tvmaze.com/shows/7","premiered":"2019-02-03","image":{"medium":"http://x/p.jpg"}}}]"#,
            ),
            "/search/shows" => Reply::ok("[]"),
            "/shows/7/episodes" => Reply::ok(r#"[{"season":1,"number":2,"name":"The storm"},{"season":1,"number":null,"name":"Special"}]"#),
            "/search/movie" if r.query.contains("api_key=k1") || r.header("authorization") == "Bearer a.b.c" => Reply::ok(
                r#"{"results":[{"id":3,"title":"The Long Way","release_date":"1999-01-01","poster_path":"/old.jpg"},
                    {"id":4,"title":"The Long Way","release_date":"2019-05-01","poster_path":"/new.jpg"}]}"#,
            ),
            _ => Reply::status(401),
        })
        .await;
        let s = Services { series: srv.url(""), films: srv.url(""), posters: "https://img".into() };
        let f = s.series("harbour lights", 0).await.unwrap().unwrap();
        assert_eq!((f.title.as_str(), f.year, f.picture.as_str()), ("Harbour Lights", 2019, "http://x/p.jpg"));
        assert_eq!(f.episodes, [(1, 2, "The storm".into())]);
        assert_eq!(s.series("Nobody Knows", 0).await.unwrap(), None);
        assert_eq!(s.series("Harbour Lights", 1980).await.unwrap(), None, "another one of that name");
        for key in ["k1", "a.b.c"] {
            let f = s.film("The Long Way", 2019, key).await.unwrap().unwrap();
            assert_eq!((f.picture.as_str(), f.link.as_str()), ("https://img/new.jpg", "https://www.themoviedb.org/movie/4"));
        }
        let e = s.film("The Long Way", 2019, "secret").await.unwrap_err().to_string();
        assert!(e.contains("401") && !e.contains("secret"), "{e}");
    }
}
