use super::*;
use dl_core::jobs::JobStatus;
use serde_json::{json,Value};
#[tokio::test]
async fn queued_jobs_are_private_explicit_and_idempotent(){
 let fixture=Fixture::new(Mode::Ranges,4096,false);let dir=TempDir::new().unwrap();let engine=Engine::open(dir.path().join("state")).unwrap();
 let input=json!({"source":{"url":format!("{}?token=hidden",fixture.url),"headers":{"Authorization":"Bearer private"}}});
 let job=engine.submit_job("download",input.clone(),Some("once")).unwrap();
 assert_eq!(engine.submit_job("download",input.clone(),Some("once")).unwrap().id,job.id);
 let mut changed=input.clone();changed["max_bytes"]=json!(8192);
 assert_eq!(engine.submit_job("download",changed,Some("once")).unwrap_err().code,"IDEMPOTENCY_CONFLICT");
 assert_eq!(fixture.requests.load(Ordering::Relaxed),0);assert!(engine.tasks().unwrap().is_empty());
 engine.run_worker(true,CancellationToken::new()).await.unwrap();
 let done=engine.job(&job.id).unwrap();assert_eq!(done.status,JobStatus::Completed);
 let public=serde_json::to_string(&done).unwrap();assert!(!public.contains("hidden"));assert!(!public.contains("Bearer"));assert!(!public.contains(&fixture.url));
 let task=engine.task(done.task_id.as_ref().unwrap()).unwrap();assert_eq!(std::fs::read(&task.path).unwrap(),*fixture.data);
 assert!(task.path.starts_with(dir.path().join("state/jobs")));
 let requests=fixture.requests.load(Ordering::Relaxed);engine.retry_job(&job.id).unwrap();engine.run_worker(true,CancellationToken::new()).await.unwrap();
 assert_eq!(fixture.requests.load(Ordering::Relaxed),requests);assert_eq!(engine.tasks().unwrap().len(),1);
}
#[tokio::test]
async fn cancelled_queue_entries_do_not_touch_the_network(){
 let fixture=Fixture::new(Mode::Ranges,4096,false);let dir=TempDir::new().unwrap();let engine=Engine::open(dir.path().join("state")).unwrap();
 let job=engine.submit_job("download",json!({"url":fixture.url}),None).unwrap();
 assert_eq!(engine.cancel_job(&job.id).unwrap().status,JobStatus::Cancelled);
 assert_eq!(engine.run_worker(true,CancellationToken::new()).await.unwrap()["processed"],0);
 assert_eq!(fixture.requests.load(Ordering::Relaxed),0);assert!(engine.tasks().unwrap().is_empty());
}
#[tokio::test]
async fn queue_accepts_work_during_transfer_and_cancel_retry_keeps_task(){
 let fixture=Fixture::new(Mode::Ranges,5<<20,true);let dir=TempDir::new().unwrap();let engine=Arc::new(Engine::open(dir.path().join("state")).unwrap());
 let first=engine.submit_job("download",json!({"url":fixture.url,"connections":1}),None).unwrap();
 let worker=engine.clone();let active=tokio::spawn(async move{worker.run_worker(true,CancellationToken::new()).await});
 let mut task_id=None;
 for _ in 0..200 {
  if let Some(id)=engine.job(&first.id).unwrap().task_id && engine.progress(&id).unwrap().durable_bytes>0 {task_id=Some(id);break;}
  tokio::time::sleep(Duration::from_millis(5)).await;
 }
 let task_id=task_id.expect("worker should bind and begin its native task");
 let second=engine.submit_job("download",json!({"url":fixture.url}),None).unwrap();
 assert_eq!(engine.run_worker(true,CancellationToken::new()).await.unwrap_err().code,"BUSY");
 engine.cancel_job(&first.id).unwrap();active.await.unwrap().unwrap();
 assert_eq!(engine.job(&first.id).unwrap().status,JobStatus::Paused);
 assert_eq!(engine.job(&second.id).unwrap().status,JobStatus::Queued);
 engine.retry_job(&first.id).unwrap();engine.run_worker(true,CancellationToken::new()).await.unwrap();
 let done=engine.job(&first.id).unwrap();assert_eq!(done.status,JobStatus::Completed);assert_eq!(done.task_id.as_deref(),Some(task_id.as_str()));
 assert_eq!(std::fs::read(engine.task(&task_id).unwrap().path).unwrap(),*fixture.data);
 engine.cancel_job(&second.id).unwrap();
}
#[tokio::test]
async fn abandoned_worker_requires_retry_and_reuses_the_plan(){
 let fixture=Fixture::new(Mode::Ranges,4096,false);let dir=TempDir::new().unwrap();let engine=Engine::open(dir.path().join("state")).unwrap();
 let job=engine.submit_job("download",json!({"url":fixture.url}),None).unwrap();engine.run_worker(true,CancellationToken::new()).await.unwrap();
 let task_id=engine.job(&job.id).unwrap().task_id;let requests=fixture.requests.load(Ordering::Relaxed);
 let conn=rusqlite::Connection::open(dir.path().join("state/state.sqlite3")).unwrap();
 let body:String=conn.query_row("SELECT body FROM jobs WHERE id=?1",[&job.id],|r|r.get(0)).unwrap();let mut body:Value=serde_json::from_str(&body).unwrap();body["status"]=json!("running");body["result"]=Value::Null;
 conn.execute("UPDATE jobs SET status='running',body=?2 WHERE id=?1",rusqlite::params![job.id,body.to_string()]).unwrap();
 engine.run_worker(true,CancellationToken::new()).await.unwrap();assert_eq!(engine.job(&job.id).unwrap().status,JobStatus::Interrupted);assert_eq!(fixture.requests.load(Ordering::Relaxed),requests);
 engine.retry_job(&job.id).unwrap();engine.run_worker(true,CancellationToken::new()).await.unwrap();let done=engine.job(&job.id).unwrap();assert_eq!(done.status,JobStatus::Completed);assert_eq!(done.task_id,task_id);assert_eq!(fixture.requests.load(Ordering::Relaxed),requests);
}
