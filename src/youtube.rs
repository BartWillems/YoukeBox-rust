use diesel::pg::PgConnection;

use video::{NewVideo, Video};
use room::Room;
use rocket::http::Status;
use rocket::response::Failure;
use std::time::SystemTime;
use std::io::Read;

pub struct ApiKey(pub String);

#[derive(FromForm)]
pub struct YoutubeQuery {
    pub query: String,
}

#[allow(non_snake_case)]
#[derive(Deserialize)]
pub struct YoutubeVideoId {
    pub kind: String,
    pub videoId: String,
}

#[derive(Deserialize)]
pub struct YoutubeVideoThumbnail {
    pub url: String,
    pub width: i16,
    pub height: i16,
}

#[derive(Deserialize)]
pub struct YoutubeVideoThumbnails {
    pub default: Box<YoutubeVideoThumbnail>,
    pub medium: Box<Option<YoutubeVideoThumbnail>>,
    pub high: Box<Option<YoutubeVideoThumbnail>>,
    pub standard: Box<Option<YoutubeVideoThumbnail>>,
    pub maxres: Box<Option<YoutubeVideoThumbnail>>,
}

#[derive(Deserialize)]
pub struct Localized {
    pub title: String,
    pub description: String,
}

#[allow(non_snake_case)]
#[derive(Deserialize)]
pub struct YoutubeVideoSnippet {
    pub publishedAt: String,
    pub channelId: String,
    pub title: String,
    pub description: String,
    pub thumbnails: Box<YoutubeVideoThumbnails>,
    pub channelTitle: String,
    pub tags: Option<Vec<String>>,
    pub categoryId: Option<String>,
    pub liveBroadcastContent: String,
    pub defaultLanguage: Option<String>,
    pub localized: Box<Option<Localized>>,
    pub defaultAudioLanguage: Option<String>,
}

#[allow(non_snake_case)]
#[derive(Deserialize)]
pub struct YoutubeVideo {
    pub kind: String,
    pub etag: String,
    pub id: Box<YoutubeVideoId>,
    pub snippet: Box<YoutubeVideoSnippet>,
    pub ContentDetails: Box<Option<ContentDetails>>,
}

#[allow(non_snake_case)]
#[derive(Deserialize)]
pub struct YoutubeVideoDetailed {
    pub kind: String,
    pub etag: String,
    pub id: String,
    pub snippet: Box<YoutubeVideoSnippet>,
    pub contentDetails: Box<ContentDetails>,
}

#[allow(non_snake_case)]
#[derive(Serialize, Deserialize)]
pub struct ContentDetails {
    pub duration: String,
    pub dimension: Option<String>,
    pub definition: Option<String>,
    pub caption: Option<String>,
    pub licensedContent: Option<bool>,
    pub regionRestriction: Option<String>,
    pub projection: String,
    pub contentRating: Option<String>,
    pub hasCustomThumbnail: Option<bool>,
}

#[allow(non_snake_case)]
#[derive(Deserialize)]
pub struct PageInfo {
    pub totalResults: u32,
    pub resultsPerPage: u8,
}

// This is the full result from the youtube search api
#[allow(non_snake_case)]
#[derive(Deserialize)]
pub struct YoutubeVideos {
    pub kind: String,
    pub etag: String,
    pub nextPageToken: Option<String>,
    pub regionCode: Option<String>,
    pub pageInfo: Box<Option<PageInfo>>,
    pub items: Vec<YoutubeVideo>,
}

#[allow(non_snake_case)]
#[derive(Deserialize)]
pub struct YoutubeVideosDetailed {
    pub kind: String,
    pub etag: String,
    pub nextPageToken: Option<String>,
    pub regionCode: Option<String>,
    pub pageInfo: Box<PageInfo>,
    pub items: Vec<YoutubeVideoDetailed>,
}

impl YoutubeVideo {
    /// Returns a list of videos from Youtube
    #[inline]
    pub fn search(api_key: &str, query: &str) -> Result<String, Failure> {
        use reqwest;

        let url = format!(
            "{}/search?type=video&part=id,snippet&maxResults=20&key={}&q={}&videoCategoryId=10",
            *super::API_URL,
            api_key,
            query
        );
        let resp = reqwest::get(&url);

        match resp {
            Ok(mut resp) => {
                let mut content = String::new();
                resp.read_to_string(&mut content).unwrap();
                YoutubeVideo::get_video_durations(api_key, Some(&content))
            }
            Err(_) => Err(Failure(Status::InternalServerError)),
        }
    }

    // Fetches the duration from Youtube for a list of videos
    fn get_video_durations(api_key: &str, json_videos: Option<&String>) -> Result<String, Failure> {
        use serde_json;
        use reqwest;

        let videos;
        let mut url: String = format!("{}/videos?id=", *super::API_URL).to_string();

        match json_videos {
            Some(json_videos) => {
                videos = Some(json_videos).unwrap();
            }
            None => return Err(Failure(Status::InternalServerError)),
        }

        let result = serde_json::from_str(videos);
        let videos: YoutubeVideos;

        match result {
            Ok(result) => videos = result,
            Err(_) => return Err(Failure(Status::InternalServerError)),
        }

        for youtube_video in &videos.items {
            url = format!("{},{}", url, youtube_video.id.videoId);
        }

        url = format!("{}&part=id,snippet,contentDetails&key={}", url, api_key);
        let resp = reqwest::get(&url);

        match resp {
            Ok(mut resp) => {
                let mut content = String::new();
                resp.read_to_string(&mut content).unwrap();
                Ok(content)
            }
            Err(_) => Err(Failure(Status::InternalServerError)),
        }
    }
    // Takes a string of youtube video id's seperated by a comma
    // eg: ssxNqBPRL6Y,_wy4tuFEpz0,...
    // Those videos will be searched on youtube and added to the videos db table
    pub fn get(
        api_key: &str,
        conn: &PgConnection,
        video_id: &[String],
        room_id: i64,
    ) -> Result<Vec<Video>, Failure> {
        use schema::videos;
        use reqwest;
        use serde_json;
        use diesel;
        use diesel::RunQueryDsl;
        use player;

        use std::collections::HashSet;

        const MAX_CONCURRENT_VIDEOS_PER_USER: usize = 20;

        let room = Room::find(conn, room_id);

        if room.is_none() {
            return Err(Failure(Status::NotFound));
        }

        let room = room.unwrap();

        let mut seen_ids: HashSet<String> = HashSet::new();
        let mut unique_ids: Vec<String> = Vec::new();

        for id in video_id {
            if seen_ids.insert(id.clone()) {
                unique_ids.push(id.clone());
            }
        }

        if unique_ids.is_empty() {
            return Ok(Vec::new());
        }

        let existing = videos::table
            .filter(videos::room_id.eq(room.id))
            .filter(videos::played.eq(false))
            .load::<Video>(conn);

        let existing_ids: HashSet<String> = match existing {
            Ok(existing) => existing.into_iter().map(|v| v.video_id).collect(),
            Err(e) => {
                println!("Error while fetching existing videos: {}", e);
                return Err(Failure(Status::InternalServerError));
            }
        };

        unique_ids.retain(|id| !existing_ids.contains(id));

        if unique_ids.is_empty() {
            return Ok(Vec::new());
        }

        if unique_ids.len() > MAX_CONCURRENT_VIDEOS_PER_USER {
            return Err(Failure(Status::BadRequest));
        }

        let mut new_videos: Vec<NewVideo> = Vec::new();
        let id_list = unique_ids.join(",");

        let url = format!(
            "{}/videos?id={}&part=id,snippet,contentDetails&key={}",
            *super::API_URL,
            id_list,
            api_key
        );

        let resp = reqwest::get(&url);
        let mut content = String::new();

        match resp {
            Ok(mut resp) => {
                resp.read_to_string(&mut content).unwrap();
            }
            Err(_) => return Err(Failure(Status::InternalServerError)),
        }

        let result: YoutubeVideosDetailed = serde_json::from_str(&content).unwrap();

        for youtube_video in &result.items {
            let new_video = NewVideo {
                video_id: youtube_video.id.to_string(),
                title: youtube_video.snippet.title.to_string(),
                description: Some(youtube_video.snippet.description.to_string()),
                room_id: room.id,
                duration: youtube_video.contentDetails.duration.to_string(),
                added_on: SystemTime::now(),
            };

            new_videos.push(new_video);
        }

        let result = diesel::insert_into(videos::table)
            .values(&new_videos)
            .get_results(conn);

        match result {
            Ok(result) => {
                player::start_playing(room);
                Ok(result)
            }
            Err(e) => {
                println!("{}", e);
                Err(Failure(Status::InternalServerError))
            }
        }
    }
}
