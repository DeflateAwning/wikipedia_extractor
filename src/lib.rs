#![doc = include_str!("../README.md")]
use bzip2::read::MultiBzDecoder;
use std::io::{BufReader, Cursor, Read};
use std::{fs::File, io::Result};

use xml::reader::{EventReader, Events, XmlEvent};

/// An iterator over Wikipedia articles
pub struct WikipediaIterator {
    iter: Events<BufReader<Box<dyn Read>>>,
}

impl WikipediaIterator {
    /// Create a new iterator given the path to a Wikipedia XML dump.
    /// Accepts both plain `.xml` files and bzip2-compressed `.xml.bz2` files.
    pub fn new(path: &str) -> Result<WikipediaIterator> {
        Self::from_reader(File::open(path)?)
    }

    /// Create a new iterator from any reader over a Wikipedia XML dump.
    /// bzip2-compressed data is detected by its magic bytes (`BZh`).
    pub fn from_reader<R: Read + 'static>(mut reader: R) -> Result<WikipediaIterator> {
        let mut magic = Vec::new();
        reader.by_ref().take(3).read_to_end(&mut magic)?;
        let is_bz2 = magic == b"BZh";
        let reader = Cursor::new(magic).chain(reader);
        let reader: Box<dyn Read> = if is_bz2 {
            Box::new(MultiBzDecoder::new(reader))
        } else {
            Box::new(reader)
        };
        let parser = EventReader::new(BufReader::new(reader));
        let iter = parser.into_iter();

        Ok(WikipediaIterator { iter })
    }
}

/// A Wikipedia article
pub struct WikipediaArticle {
    /// the title of the article
    pub title: String,
    /// the content of the article
    pub content: String,
}

impl Iterator for WikipediaIterator {
    type Item = WikipediaArticle;

    /// get the next article
    fn next(&mut self) -> Option<Self::Item> {
        let mut current_element_name = String::new();
        let mut article = None;
        for e in &mut self.iter {
            match e {
                Ok(XmlEvent::StartElement { name, .. }) => {
                    current_element_name =
                        name.to_string().split('}').next_back()?.trim().to_string();
                }
                Ok(XmlEvent::Characters(text)) => {
                    if current_element_name == "title" {
                        let title = text.trim().replace(" ", "_").replace("/", "__");
                        article = Some(WikipediaArticle {
                            title,
                            content: "".to_string(),
                        });
                    } else if current_element_name == "text" {
                        let text = text.trim();
                        if let Some(article) = &mut article {
                            article.content = text.to_string();
                        }
                        return article.take();
                    }
                }
                Err(e) => {
                    eprintln!("Error: {e}");
                    break;
                }
                _ => {}
            }
        }
        None
    }
}
