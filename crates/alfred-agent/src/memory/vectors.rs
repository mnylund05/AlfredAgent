// ChromaDB vector store integration.
//
// Ported from `alfred-memory/vector_store.py`.
// Uses reqwest to communicate with ChromaDB HTTP API for semantic search.

use reqwest::Client;
use serde::{Deserialize, Serialize};
use tracing::debug;

/// ChromaDB client for vector similarity search.
pub struct ChromaClient {
    client: Client,
    base_url: String,
    collection_name: String,
}

#[derive(Debug, Serialize)]
struct AddRequest {
    ids: Vec<String>,
    documents: Option<Vec<String>>,
    embeddings: Option<Vec<Vec<f32>>>,
    metadatas: Option<Vec<serde_json::Value>>,
}

#[derive(Debug, Serialize)]
#[allow(dead_code)] // serialized to JSON for ChromaDB API
struct QueryRequest {
    query_embeddings: Vec<Vec<f32>>,
    n_results: usize,
    include: Vec<String>,
}

#[derive(Debug, Serialize)]
struct QueryByTextRequest {
    query_texts: Vec<String>,
    n_results: usize,
    include: Vec<String>,
}

#[derive(Debug, Deserialize)]
#[allow(dead_code)] // deserialized from ChromaDB API response
struct QueryResponse {
    ids: Vec<Vec<String>>,
    documents: Option<Vec<Vec<String>>>,
    distances: Option<Vec<Vec<f64>>>,
    metadatas: Option<Vec<Vec<serde_json::Value>>>,
}

#[derive(Debug, Deserialize)]
#[allow(dead_code)] // deserialized from API response
struct CollectionInfo {
    name: String,
    metadata: Option<serde_json::Value>,
}

/// A single search result from the vector store.
#[derive(Debug, Clone, Serialize)]
#[allow(dead_code)] // returned by ChromaClient::query()
pub struct SearchResult {
    pub id: String,
    pub document: String,
    pub distance: f64,
    pub metadata: Option<serde_json::Value>,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_chroma_client_new() {
        let client = ChromaClient::new("http://localhost:8000", "memories");
        assert_eq!(client.base_url, "http://localhost:8000");
        assert_eq!(client.collection_name, "memories");
    }

    #[test]
    fn test_collection_url() {
        let client = ChromaClient::new("http://localhost:8000", "memories");
        assert_eq!(
            client.collection_url(),
            "http://localhost:8000/api/v1/collections/memories"
        );
    }

    #[test]
    fn test_search_result_serialization() {
        let result = SearchResult {
            id: "doc-1".into(),
            document: "hello world".into(),
            distance: 0.5,
            metadata: Some(serde_json::json!({"source": "test"})),
        };
        let json = serde_json::to_string(&result).unwrap();
        assert!(json.contains("doc-1"));
        assert!(json.contains("hello world"));
    }

    #[test]
    fn test_query_by_text_request_serialization() {
        let req = QueryByTextRequest {
            query_texts: vec!["what is the weather".into()],
            n_results: 5,
            include: vec!["documents".into(), "distances".into()],
        };
        let json = serde_json::to_string(&req).unwrap();
        assert!(json.contains("query_texts"));
        assert!(json.contains("what is the weather"));
        assert!(!json.contains("query_embeddings"));
    }

    #[test]
    fn test_parse_query_response_with_results() {
        let response = QueryResponse {
            ids: vec![vec!["id-1".into(), "id-2".into()]],
            documents: Some(vec![vec!["doc one".into(), "doc two".into()]]),
            distances: Some(vec![vec![0.1, 0.5]]),
            metadatas: Some(vec![vec![
                serde_json::json!({"source": "a"}),
                serde_json::json!({"source": "b"}),
            ]]),
        };
        let results = ChromaClient::parse_query_response(response).unwrap();
        assert_eq!(results.len(), 2);
        assert_eq!(results[0].id, "id-1");
        assert_eq!(results[0].document, "doc one");
        assert!((results[0].distance - 0.1).abs() < f64::EPSILON);
        assert_eq!(results[1].id, "id-2");
        assert_eq!(results[1].document, "doc two");
        assert!((results[1].distance - 0.5).abs() < f64::EPSILON);
    }

    #[test]
    fn test_parse_query_response_empty() {
        let response = QueryResponse {
            ids: vec![vec![]],
            documents: Some(vec![vec![]]),
            distances: Some(vec![vec![]]),
            metadatas: Some(vec![vec![]]),
        };
        let results = ChromaClient::parse_query_response(response).unwrap();
        assert!(results.is_empty());
    }

    #[test]
    fn test_parse_query_response_missing_optional_fields() {
        let response = QueryResponse {
            ids: vec![vec!["id-1".into()]],
            documents: None,
            distances: None,
            metadatas: None,
        };
        let results = ChromaClient::parse_query_response(response).unwrap();
        assert_eq!(results.len(), 1);
        assert_eq!(results[0].id, "id-1");
        assert_eq!(results[0].document, "");
        assert_eq!(results[0].distance, f64::MAX);
        assert!(results[0].metadata.is_none());
    }

    #[test]
    fn test_chroma_client_trims_trailing_slash() {
        let client = ChromaClient::new("http://localhost:8000/", "memories");
        assert_eq!(client.base_url, "http://localhost:8000");
    }

    #[test]
    fn test_collection_url_with_custom_collection() {
        let client = ChromaClient::new("http://chroma:8000", "alfred_memories");
        assert_eq!(
            client.collection_url(),
            "http://chroma:8000/api/v1/collections/alfred_memories"
        );
    }

    #[test]
    fn test_add_request_serialization() {
        let req = AddRequest {
            ids: vec!["doc-1".into()],
            documents: Some(vec!["hello world".into()]),
            embeddings: None,
            metadatas: Some(vec![serde_json::json!({"source": "test"})]),
        };
        let json = serde_json::to_string(&req).unwrap();
        assert!(json.contains("doc-1"));
        assert!(json.contains("hello world"));
        // embeddings is None, serialized as null
        assert!(json.contains("\"embeddings\":null"));
    }
}

impl ChromaClient {
    pub fn new(base_url: &str, collection_name: &str) -> Self {
        Self {
            client: Client::new(),
            base_url: base_url.trim_end_matches('/').to_string(),
            collection_name: collection_name.to_string(),
        }
    }

    /// Get the collection URL.
    fn collection_url(&self) -> String {
        format!("{}/api/v1/collections/{}", self.base_url, self.collection_name)
    }

    /// Check if ChromaDB is available.
    pub async fn is_available(&self) -> bool {
        self.client
            .get(&format!("{}/api/v1/heartbeat", self.base_url))
            .send()
            .await
            .map(|r| r.status().is_success())
            .unwrap_or(false)
    }

    /// Add documents to the collection.
    pub async fn add_documents(
        &self,
        ids: Vec<String>,
        documents: Vec<String>,
        embeddings: Option<Vec<Vec<f32>>>,
        metadatas: Option<Vec<serde_json::Value>>,
    ) -> Result<(), anyhow::Error> {
        debug!(count = ids.len(), "Adding documents to ChromaDB");

        let body = AddRequest {
            ids,
            documents: Some(documents),
            embeddings,
            metadatas,
        };

        let resp = self
            .client
            .post(&format!("{}/add", self.collection_url()))
            .json(&body)
            .send()
            .await?;

        if !resp.status().is_success() {
            let text = resp.text().await.unwrap_or_default();
            anyhow::bail!("ChromaDB add failed: {text}");
        }

        Ok(())
    }

    /// Query the collection for similar documents using pre-computed embeddings.
    ///
    /// Currently unused because documents are stored via `add_documents()` with ChromaDB's
    /// built-in embedding, and searched via `query_by_text()` which also uses the built-in
    /// embedding. This method will be used when a local embedding model is integrated
    /// (e.g., sentence-transformers via `ort`), enabling embedding computation on the
    /// cluster without depending on ChromaDB's embedding function.
    #[allow(dead_code)]
    pub async fn query(
        &self,
        embedding: Vec<f32>,
        n_results: usize,
    ) -> Result<Vec<SearchResult>, anyhow::Error> {
        debug!(n_results, "Querying ChromaDB");

        let body = QueryRequest {
            query_embeddings: vec![embedding],
            n_results,
            include: vec!["documents".to_string(), "distances".to_string(), "metadatas".to_string()],
        };

        let resp = self
            .client
            .post(&format!("{}/query", self.collection_url()))
            .json(&body)
            .send()
            .await?;

        if !resp.status().is_success() {
            let text = resp.text().await.unwrap_or_default();
            anyhow::bail!("ChromaDB query failed: {text}");
        }

        let result: QueryResponse = resp.json().await?;
        Self::parse_query_response(result)
    }

    /// Query the collection by text, letting ChromaDB handle embedding.
    ///
    /// Unlike [`query()`](Self::query) which requires pre-computed embeddings,
    /// this sends raw text to ChromaDB and relies on the collection's configured
    /// embedding function (e.g. sentence-transformers) to embed the query —
    /// matching how [`add_documents()`](Self::add_documents) auto-embeds on store.
    pub async fn query_by_text(
        &self,
        text: &str,
        n_results: usize,
    ) -> Result<Vec<SearchResult>, anyhow::Error> {
        debug!(n_results, "Querying ChromaDB by text");

        let body = QueryByTextRequest {
            query_texts: vec![text.to_string()],
            n_results,
            include: vec![
                "documents".to_string(),
                "distances".to_string(),
                "metadatas".to_string(),
            ],
        };

        let resp = self
            .client
            .post(&format!("{}/query", self.collection_url()))
            .json(&body)
            .send()
            .await?;

        if !resp.status().is_success() {
            let text = resp.text().await.unwrap_or_default();
            anyhow::bail!("ChromaDB query failed: {text}");
        }

        let result: QueryResponse = resp.json().await?;
        Self::parse_query_response(result)
    }

    /// Parse a ChromaDB query response into search results.
    fn parse_query_response(result: QueryResponse) -> Result<Vec<SearchResult>, anyhow::Error> {
        let mut search_results = Vec::new();
        if let Some(ids) = result.ids.first() {
            let documents = result.documents.as_ref().and_then(|d| d.first());
            let distances = result.distances.as_ref().and_then(|d| d.first());
            let metadatas = result.metadatas.as_ref().and_then(|m| m.first());

            for (i, id) in ids.iter().enumerate() {
                search_results.push(SearchResult {
                    id: id.clone(),
                    document: documents
                        .and_then(|d| d.get(i))
                        .cloned()
                        .unwrap_or_default(),
                    distance: distances
                        .and_then(|d| d.get(i))
                        .copied()
                        .unwrap_or(f64::MAX),
                    metadata: metadatas.and_then(|m| m.get(i)).cloned(),
                });
            }
        }
        Ok(search_results)
    }

    /// Delete documents by IDs.
    pub async fn delete(&self, ids: Vec<String>) -> Result<(), anyhow::Error> {
        debug!(count = ids.len(), "Deleting from ChromaDB");

        let body = serde_json::json!({ "ids": ids });

        let resp = self
            .client
            .post(&format!("{}/delete", self.collection_url()))
            .json(&body)
            .send()
            .await?;

        if !resp.status().is_success() {
            let text = resp.text().await.unwrap_or_default();
            anyhow::bail!("ChromaDB delete failed: {text}");
        }

        Ok(())
    }

    /// Get collection info.
    #[allow(dead_code)] // available for diagnostics and health checks
    pub async fn get_collection_info(&self) -> Result<serde_json::Value, anyhow::Error> {
        let resp = self
            .client
            .get(&self.collection_url())
            .send()
            .await?;

        if !resp.status().is_success() {
            let text = resp.text().await.unwrap_or_default();
            anyhow::bail!("ChromaDB get collection failed: {text}");
        }

        let info: serde_json::Value = resp.json().await?;
        Ok(info)
    }
}
