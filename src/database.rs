use std::sync::LazyLock;
use std::{collections::HashMap, fs, path::PathBuf};

use crate::cgwiki::input::Input;
use crate::database_import;
use crate::model::name_reference::NameReference;
use crate::settings;
use crate::utility::clean_quest_name;
use anyhow::{Context, Result, anyhow};
use ironworks::excel::{Excel, Field};
use regex::Regex;
use rusqlite::{Connection, params};

use crate::{
    cgwiki::formatter::format_string, model::quest_battle::QuestBattle, utility::head_all,
};

use crate::model::quest::Quest;

static REGEX_OWNER_CHECK: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^[A-Z]\w+'s? ").unwrap());

pub struct Database {
    pub conn: Connection,
    pub quest_sys_define_map: HashMap<String, i32>,
}

impl Database {
    pub fn new(connection: Connection, defines: HashMap<String, i32>) -> Self {
        Self {
            conn: connection,
            quest_sys_define_map: defines,
        }
    }

    pub fn create(excel: &Excel, force_update: bool) -> Result<Database> {
        let p: PathBuf = settings::get_cache_path()?;
        if let Some(parent) = p.parent() {
            fs::create_dir_all(parent)
                .with_context(|| format!("Unable to create cache directory at {:?}", parent))?;
        }
        let mut conn = Connection::open(&p)
            .with_context(|| format!("Unable to open or create cache db {:?}", p))?;
        // Create version table
        let _ = conn.execute(
            "CREATE TABLE IF NOT EXISTS sheet_version (name TEXT PRIMARY KEY, version TEXT)",
            [],
        )?;
        database_import::import_or_create_tables(excel, &mut conn, force_update)?;

        let map = get_define_dict(&mut conn)?;

        Ok(Database::new(conn, map))
    }

    pub fn get_name_in_table(
        &self,
        table: &str,
        name_column: &str,
        id: i32,
    ) -> Result<Option<String>> {
        let query_name_str = format!("SELECT {} FROM {} WHERE RowId = ?", name_column, table);

        let query_name: Option<String> =
            self.conn
                .query_row(&query_name_str, params![id], |row| row.get(0))?;

        match query_name {
            Some(val) if !val.is_empty() => Ok(Some(val)),
            _ => Ok(None),
        }
    }

    pub fn get_level_ref(&self, id: i32) -> Result<Option<NameReference>> {
        let mut statement = self
            .conn
            .prepare_cached("SELECT Object,EventId,Type FROM Level WHERE RowId = ?")?;

        let mut query_name_2 = statement.query(params![id])?;

        if let Ok(Some(row)) = query_name_2.next() {
            let obj: i32 = row.get("Object")?;
            // let event: i32 = row.get("EventId")?;
            let obj_type: i32 = row.get("Type")?;
            match obj_type {
                5 => Ok(None), // Might be a position for script character creation
                6 => Ok(None), // ?
                8 => Ok(self
                    .get_name_in_table("ENpcResident", "Singular", obj)?
                    .map(|name| NameReference::new(head_all(&name), obj))),
                9 => Ok(self
                    .get_name_in_table("BNpcName", "Singular", obj)?
                    .map(|name| NameReference::new(head_all(&name), obj))),
                12 => Ok(None), // Aetheryte references?
                14 => Ok(None), // Gathering points
                49 if obj == 5000000 => Ok(Some(NameReference::new(
                    "BASE_ID_EVENT_RANGE".to_string(),
                    obj,
                ))),
                _ => Ok(None),
            }
        } else {
            Ok(None)
        }
    }

    pub fn get_item_name(&self, id: i32) -> Result<Option<String>> {
        if id == 0 {
            return Ok(None);
        }
        match id {
            1..65536 => self.get_name_in_table("Item", "Name", id),
            2000000..3000000 => self.get_name_in_table("EventItem", "Name", id),
            _ => Ok(None),
        }
    }

    pub fn get_item_qty_desc(
        &self,
        id: i32,
        count: i32,
        is_hq: bool,
        dye: i32,
    ) -> Result<Option<String>> {
        if id == 0 {
            return Ok(None);
        }
        let hq_suffix = if is_hq { " {{HQ}}" } else { "" };

        let dye_color = if dye > 0
            && let Some(x) = self.get_name_in_table("Stain", "Name", dye)?
        {
            format!(" ({x})")
        } else {
            String::new()
        };

        let table_name = match id {
            1..=65535 => "Item",
            2000000..3000000 => "EventItem",
            _ => {
                return Ok(None);
            }
        };

        let query_name_str = format!(
            "SELECT Name,Singular,Plural,StartsWithVowel FROM {} WHERE RowId = ?",
            table_name
        );

        let mut statement_item = self.conn.prepare_cached(&query_name_str)?;

        let (name, single, plural, vowel) = statement_item.query_row(params![id], |row| {
            Ok((
                row.get::<_, String>(0)?,
                row.get::<_, String>(1)?,
                row.get::<_, String>(2)?,
                row.get::<_, i32>(3)? != 0,
            ))
        })?;

        // Up to 3: name, full name, qty
        let mut item_link_parts: Vec<String> = Vec::with_capacity(3);
        item_link_parts.push(name.clone());

        let temp_name;
        if count == 1 {
            // Noun ownership e.g. Azeyma's Sleeve
            if REGEX_OWNER_CHECK.is_match(&single) {
                temp_name = format!("{single}{dye_color}");
            } else if id < 65536 {
                // regular item, probably not significant
                let article = if vowel { "an" } else { "a" };
                temp_name = format!("{article} {single}{dye_color}");
            } else {
                // event item, probably significant
                temp_name = format!("the {single}{dye_color}");
            }
        } else {
            temp_name = format!("{plural}{dye_color}");
        }
        if temp_name != name {
            item_link_parts.push(temp_name);
        }
        if is_hq {
            item_link_parts.push("hq=true".to_string());
        }
        if count != 1 {
            item_link_parts.push(format!("qty={count}"));
        }

        Ok(Some(format!(
            "{{{{i|{}}}}}{hq_suffix}",
            item_link_parts.join("|")
        )))
    }

    pub fn get_item_qty(
        &self,
        id: i32,
        count: i32,
        is_hq: bool,
        dye: i32,
    ) -> Result<Option<String>> {
        if id == 0 {
            return Ok(None);
        }
        let item_name_col = if count == 1 { "Singular" } else { "Plural" };
        let hq = if is_hq { " HQ " } else { " " };
        let item_name = match id {
            1..65536 => self.get_name_in_table("Item", item_name_col, id)?,
            2000000..3000000 => self.get_name_in_table("EventItem", item_name_col, id)?,
            _ => None,
        }
        .unwrap_or(format!("#{id}"));

        let mut combined = format!("{count}{hq}{item_name}");
        if dye > 0
            && let Some(x) = self.get_name_in_table("Stain", "Name", dye)?
        {
            combined.push_str(format!(" ({})", head_all(&x)).as_str());
        }

        Ok(Some(combined))
    }

    pub fn get_event_npc(&self, id: i32) -> Result<Option<String>> {
        let name_opt = self.get_name_in_table("ENpcResident", "Singular", id)?;

        Ok(name_opt.map(|name| head_all(&name)))
    }

    pub fn get_name_from_id(&self, id: i32) -> Result<Option<String>> {
        match id {
            5000000 => Ok(Some("BASE_ID_EVENT_RANGE".to_string())),
            5010000 => Ok(Some("BASE_ID_PLAYER".to_string())),
            5020000 => Ok(Some("BASE_ID_TERRITORY_TYPE".to_string())),
            1000000..2000000 => Ok(self
                .get_name_in_table("ENpcResident", "Singular", id)?
                .map(|name| head_all(&name))),
            2000000..3000000 => Ok(self
                .get_name_in_table("EObjName", "Singular", id)?
                .map(|name| head_all(&name))),
            _ => Ok(None),
        }
    }

    pub fn get_all_quests(&self) -> Result<Vec<Quest>> {
        let mut statement_quest = self.conn.prepare("SELECT Quest.*,JournalGenre.Name GenreName,JournalCategory.Name CategoryName,JournalSection.Name SectionName FROM Quest left join JournalGenre on Quest.JournalGenre=JournalGenre.RowId left join JournalCategory on JournalGenre.JournalCategory=JournalCategory.RowId left join JournalSection on JournalCategory.JournalSection=JournalSection.RowId WHERE Quest.Id IS NOT NULL AND Quest.Id<>''")?;

        println!("Querying all quests");
        let mut query_quest = statement_quest.query(params![])?;

        let mut ret = Vec::new();
        println!("Query done. Parsing...");
        while let Some(row) = query_quest.next()? {
            ret.push(Quest::from_row(&self, row)?);
        }

        println!("Parsing done.");
        Ok(ret)
    }

    pub fn get_quest(&self, index: i32) -> Result<Option<Quest>> {
        let mut statement_quest = self.conn.prepare_cached("SELECT *,JournalGenre.Name GenreName,JournalCategory.Name CategoryName,JournalSection.Name SectionName FROM Quest left join JournalGenre on Quest.JournalGenre=JournalGenre.RowId left join JournalCategory on JournalGenre.JournalCategory=JournalCategory.RowId left join JournalSection on JournalCategory.JournalSection=JournalSection.RowId WHERE Quest.RowId = ?")?;

        let mut query_quest = statement_quest.query(params![index])?;

        match query_quest.next()? {
            Some(row) => Ok(Some(Quest::from_row(&self, row)?)),
            _ => Ok(None),
        }
    }

    pub fn get_quest_name(&self, index: i32) -> Result<Option<String>> {
        let query_quest = self
            .conn
            .prepare_cached("SELECT name FROM Quest WHERE RowId = ?")?
            .query_row(params![index], |row| row.get(0));

        match query_quest {
            Ok(name) => {
                let temp_name: String = name;
                Ok(Some(clean_quest_name(&temp_name)))
            }
            Err(rusqlite::Error::QueryReturnedNoRows) => Ok(None),
            Err(e) => Err(e.into()),
        }
    }

    pub fn get_quest_battle(&self, index: i32) -> Result<Option<QuestBattle>> {
        let mut statement_quest = self
            .conn
            .prepare_cached("SELECT * FROM QuestBattle WHERE RowId = ?")?;

        let mut query_quest = statement_quest.query(params![index])?;

        match query_quest.next()? {
            Some(row) => Ok(Some(QuestBattle::from_row(row)?)),
            _ => Ok(None),
        }
    }

    pub fn get_quest_text_map(
        &self,
        excel: &Excel,
        quest_id: &String,
    ) -> Result<HashMap<String, String>> {
        if quest_id.len() != 15 {
            return Err(anyhow!(
                "Couldn't fetch dialogue map: quest ID {quest_id} is not 15 characters long"
            ));
        }
        let folder = &quest_id[10..13];
        let path_dialogue = format!("quest/{}/{}", folder, quest_id);
        let quest_sheet = excel.sheet(path_dialogue)?;
        let cols = quest_sheet.columns()?;
        let mut ret = HashMap::new();
        let temp_input = Input::new();
        for row in quest_sheet {
            let key = row.field(cols.get(0).unwrap())?;
            let val = row.field(cols.get(1).unwrap())?;
            if let (Field::String(k), Field::String(v)) = (key, val) {
                let k = format_string(excel, &k, &temp_input);
                let v = format_string(excel, &v, &temp_input);
                ret.insert(k, v);
            }
        }
        Ok(ret)
    }

    pub fn get_quest_dialogue_line(
        &self,
        excel: &Excel,
        quest: &Quest,
        input: Option<&Input>,
        key: &str,
    ) -> Result<Option<String>> {
        if quest.quest_id.len() != 15 {
            return Err(anyhow!(
                "Couldn't fetch dialogue map: quest ID {} is not 15 characters long",
                quest.quest_id
            ));
        }
        let folder = &quest.quest_id[10..13];
        let path_dialogue = format!("quest/{}/{}", folder, quest.quest_id);
        let quest_sheet = excel.sheet(path_dialogue)?;
        let cols = quest_sheet.columns()?;
        let mut ret = None;
        for row in quest_sheet {
            let key_field = row.field(cols.get(0).unwrap())?;
            let val_field = row.field(cols.get(1).unwrap())?;
            if let (Field::String(key_se), Field::String(val_se)) = (key_field, val_field) {
                let ti = Input::new();
                let temp_input = input.unwrap_or(&ti);
                let key_sheet = format_string(excel, &key_se, temp_input);
                if key == key_sheet {
                    let val_sheet = format_string(excel, &val_se, temp_input);
                    ret = Some(val_sheet);
                    break;
                }
            }
        }
        Ok(ret)
    }

    // pub fn get_quest_define_map(&self, index: i32) -> Result<HashMap<String, i32>> {
    //     let mut res = HashMap::new();
    //     let mut statement_like = self
    //         .conn
    //         .prepare_cached("SELECT Text,DefineValue FROM QuestDefineClient WHERE RowId = ?")?;
    //     let result_like =
    //         statement_like.query_map(params![index], |row| Ok((row.get(0)?, row.get(1)?)))?;

    //     for row in result_like {
    //         let (key, val) = row?;
    //         res.insert(key, val);
    //     }

    //     Ok(res)
    // }

    pub fn get_text_map(&self, excel: &Excel, path: &String) -> Result<HashMap<String, String>> {
        let quest_sheet = excel.sheet(path)?;
        let cols = quest_sheet.columns()?;
        let mut ret = HashMap::new();
        let temp_input = Input::new();
        for row in quest_sheet {
            let key = row.field(cols.get(0).unwrap())?;
            let val = row.field(cols.get(1).unwrap())?;
            if let (Field::String(k), Field::String(v)) = (key, val) {
                let k = format_string(excel, &k, &temp_input);
                let v = format_string(excel, &v, &temp_input);
                ret.insert(k, v);
            }
        }
        Ok(ret)
    }

    pub fn get_matching_quests_by_title(&self, search: &String) -> Result<Vec<(i32, String, i32)>> {
        let mut res = Vec::new();

        let mut statement_exact = self
            .conn
            .prepare_cached("SELECT RowId,name,IssuerStart FROM Quest WHERE name = ?")?;
        let result_exact = statement_exact.query_map(params![search], |row| {
            Ok((row.get(0)?, row.get(1)?, row.get(2)?))
        })?;

        for row in result_exact {
            res.push(row?);
        }

        if res.len() == 1 {
            return Ok(res);
        }

        let mut statement_like = self
            .conn
            .prepare_cached("SELECT RowId,name,IssuerStart FROM Quest WHERE name LIKE ?")?;
        let search_like = format!("%{}%", search);
        let result_like = statement_like.query_map(params![search_like], |row| {
            Ok((row.get(0)?, row.get(1)?, row.get(2)?))
        })?;

        for row in result_like {
            res.push(row?);
        }

        Ok(res)
    }

    pub fn get_matching_quests_by_number(&self, search: i32) -> Result<Vec<(i32, String, i32)>> {
        let mut res = Vec::new();

        let mut statement = self
            .conn
            .prepare_cached("SELECT RowId,name,IssuerStart FROM Quest WHERE RowId = ?")?;
        let result = statement.query_map(params![search], |row| {
            Ok((row.get(0)?, row.get(1)?, row.get(2)?))
        })?;

        for row in result {
            res.push(row?);
        }

        Ok(res)
    }

    pub fn get_matching_quests_by_id(&self, search: &String) -> Result<Vec<(i32, String, i32)>> {
        let mut res = Vec::new();

        let mut statement = self
            .conn
            .prepare_cached("SELECT RowId,name,IssuerStart FROM Quest WHERE id LIKE ?")?;
        let search_like = format!("%{}%", search);
        let result = statement.query_map(params![search_like], |row| {
            Ok((row.get(0)?, row.get(1)?, row.get(2)?))
        })?;

        for row in result {
            res.push(row?);
        }

        Ok(res)
    }

    pub fn get_cutscene_path(&self, index: i32) -> Result<Option<String>> {
        let query_quest = self
            .conn
            .prepare_cached("SELECT Path FROM Cutscene WHERE RowId = ?")?
            .query_row(params![index], |row| row.get(0));

        match query_quest {
            Ok(name) => Ok(Some(name)),
            Err(rusqlite::Error::QueryReturnedNoRows) => Ok(None),
            Err(e) => Err(e.into()),
        }
    }

    pub fn get_bgm_link(&self, index: i32) -> Result<Option<String>> {
        if SONG_LOOKUP.contains_key(&index) {
            return Ok(Some(SONG_LOOKUP[&index].to_string()));
        }
        let query_quest = self
            .conn
            .prepare_cached("SELECT File FROM BGM WHERE RowId = ?")?
            .query_row(params![index], |row| row.get(0));

        match query_quest {
            Ok(name) => Ok(Some(name)),
            Err(rusqlite::Error::QueryReturnedNoRows) => Ok(None),
            Err(e) => Err(e.into()),
        }
    }
}

static SONG_LOOKUP: LazyLock<HashMap<i32, &str>> = LazyLock::new(|| {
    HashMap::from([
        (0, "None"),
        (1, "None"),
        (2, "Prelude - Rebirth"),
        (3, "Dreams Aloft"),
        (4, "Prelude - Discoveries"),
        (5, "Behind Closed Doors"),
        (6, "Wailers and Waterwheels"),
        (7, "Dance of the Fireflies"),
        (8, "Serenity"),
        (9, "Serenity"),
        (10, "Serenity"),
        (11, "Serenity"),
        (12, "Serenity"),
        (13, "The Land Bends"),
        (14, "Tenacity"),
        (15, "Slumber Disturbed"),
        (16, "The Promise of Plunder"),
        (17, "The Dark's Embrace"),
        (18, "Victory!"),
        (20, "Victory!"),
        (21, "Victory!"),
        (23, "The Hero of Hatchingtide"),
        (24, "Greenwrath"),
        (25, "I Am the Sea"),
        (26, "A Sailor Never Sleeps"),
        (27, "On Westerly Winds"),
        (28, "On Westerly Winds"),
        (29, "On Westerly Winds"),
        (30, "On Westerly Winds"),
        (31, "On Westerly Winds"),
        (32, "Currents"),
        (33, "The Land Breathes"),
        (35, "From the Depths"),
        (36, "Torn from the Heavens"),
        (37, "A Fine Death"),
        (38, "Nemesis"),
        (39, "Pennons Aloft"),
        (40, "Brothers in Arms"),
        (41, "The Maiden's Lament"),
        (42, "A Thousand Screams"),
        (43, "Lipflaps on Longstops"),
        (44, "A New Hope"),
        (45, "Sultana Dreaming"),
        (46, "To the Sun"),
        (47, "To the Sun"),
        (48, "To the Sun"),
        (49, "To the Sun"),
        (50, "To the Sun"),
        (51, "Fleeting Rays"),
        (52, "The Land Burns"),
        (53, "Below"),
        (54, "The Ludus"),
        (55, "The Gift of Life"),
        (56, "Calling"),
        (57, "Discordance"),
        (58, "Beyond the Unknown"),
        (59, "Slither"),
        (60, "Intertwined"),
        (61, "Bo-down"),
        (62, "Eorzea de Chocobo"),
        (63, "Into the Adder's Den"),
        (64, "Maelstrom Command"),
        (65, "The Hall of Flames"),
        (66, "The Waking Sands"),
        (67, "When a Tree Falls"),
        (68, "The Tug of Fate"),
        (69, "To the Fore"),
        (70, "Whisper of the Land"),
        (71, "On Windy Meadows"),
        (72, "Twilight Over Thanalan"),
        (73, "Dewdrops & Moonbeams"),
        (74, "The Sands' Secrets"),
        (75, "Ripples in the Sea"),
        (76, "Imperial Will"),
        (77, "Defender of the Realm"),
        (78, "Fracture"),
        (79, "One Blood"),
        (80, "Conundrum"),
        (81, "Prelude - Rebirth"),
        (82, "Return of the Hero"),
        (83, "Kiss of Chaos"),
        (84, "Forever Lost"),
        (85, "Machinations"),
        (86, "The Only Path"),
        (87, "Daring Dalliances"),
        (88, "Bliss"),
        (89, "A World Apart"),
        (90, "Relics"),
        (91, "Breaking Boundaries"),
        (92, "The Echo"),
        (93, "Tranquility"),
        (94, "Without Shadow"),
        (95, "The Seventh Sun / Dawn of a New Era"),
        (96, "Sacred Bonds"),
        (97, "Canticle"),
        (98, "Where the Heart Is"),
        (99, "Dreams Aloft"),
        (100, "Supply & Demand"),
        (101, "By Design"),
        (102, "Decisions"),
        (103, "Agent of Inquiry"),
        (105, "Nature's Bounty"),
        (106, "Falling Shards"),
        (107, "Pennons Aloft"),
        (108, "Battle Theme 1.x"),
        (110, "Salt Swept"),
        (112, "My Soul to Keep"),
        (113, "From Fear to Fortitude"),
        (114, "Damnation"),
        (115, "Hard to Miss"),
        (116, "A Fell Air Falleth"),
        (117, "Skullduggery"),
        (118, "Another Round"),
        (119, "Ruby Sunrise"),
        (120, "Primal Judgement"),
        (121, "The Rider's Boon"),
        (122, "Cracks in the Wall"),
        (123, "A Tonberry's Tears"),
        (124, "Echoes of Ages Past"),
        (125, "Abomination"),
        (126, "Cold Salvation"),
        (127, "The Darkhold"),
        (128, "Miser's Folly"),
        (129, "Engage"),
        (130, "Fever Dream"),
        (131, "Serving the Light"),
        (132, "Answers"),
        (133, "Opening Theme"),
        (134, "A Curious Breed of Botherment"),
        (135, "Flightless Wings"),
        (136, "Quick as Silver, Hard as Stone"),
        (137, "Battle Drums"),
        (138, "Pitfire"),
        (141, "Fealty"),
        (142, "The Dragon's Dirge"),
        (143, "Undying Faith"),
        (144, "The Land Breaks"),
        (145, "The Land Bleeds"),
        (146, "Primal Timbre"),
        (147, "Calamity Unbound"),
        (148, "The Emperor's Wont"),
        (149, "Penitus"),
        (150, "Ultima"),
        (151, "Steel Reason"),
        (152, "Bite of the Black Wolf"),
        (153, "The Corpse Hall"),
        (154, "Thunderer"),
        (155, "Fallen Angel"),
        (156, "Under the Weight"),
        (157, "Weight of a Whisper"),
        (158, "Weight of His Will"),
        (159, "Weight of the World"),
        (160, "Heartless"),
        (161, "Flight"),
        (162, "The Maker's Ruin"),
        (163, "Blinded by Light"),
        (164, "Saber's Edge"),
        (165, "Torn from the Heavens"),
        (166, "Ruby Moonrise"),
        (167, "Serenity"),
        (168, "On Westerly Winds"),
        (169, "To the Sun"),
        (170, "Crystal Rain"),
        (171, "To the Fore"),
        (172, "The Rider's Boon"),
        (173, "Thunderer"),
        (174, "All Saints' Wake"),
        (175, "Starlight Celebration"),
        (176, "Heavensturn"),
        (177, "Reign of Pain"),
        (178, "The Seven Jesters"),
        (179, "Good King Moggle Mog XII"),
        (180, "Hubris"),
        (181, "Tumbling Down"),
        (182, "Agent of Inquiry"),
        (183, "Frontiers Within"),
        (184, "Reflections"),
        (185, "A Light in the Storm"),
        (186, "Where the Heart Is"),
        (187, "Where the Hearth Is"),
        (188, "Flibbertigibbet"),
        (189, "Smoulder"),
        (190, "Discordance"),
        (191, "Starlight and Sellswords"),
        (192, "Battle Theme 1.x"),
        (193, "Big-Boned"),
        (194, "Gluppity-Schlopp"),
        (195, "Breathless"),
        (196, "Pa-Paya"),
        (197, "The Scars of Battle"),
        (198, "Tempest"),
        (199, "Rise of the White Raven"),
        (200, "Good King Moggle Mog XII"),
        (201, "Battle on the Big Bridge"),
        (202, "Blades"),
        (203, "Wreck to the Seaman"),
        (204, "Through The Maelstrom"),
        (205, "Meteor"),
        (206, "Persistence"),
        (207, "Wrath of the Eikons"),
        (208, "Fury"),
        (209, "Beneath Bloodied Banners"),
        (210, "Birds of a Feather"),
        (211, "Thicker Than a Knife's Blade"),
        (212, "Now I Know the Truth"),
        (214, "Moonfire Faire"),
        (215, "Far from Home"),
        (216, "Horizons Calling"),
        (217, "Dark Vows"),
        (218, "Out of the Labyrinth"),
        (219, "The War Room"),
        (220, "Rouse Out!"),
        (221, "Thunder Rolls"),
        (222, "Game Theory"),
        (223, "Loss of Time"),
        (224, "Or the Egg"),
        (225, "His Holiness"),
        (226, "Answers - Reprise"),
        (227, "The Corpse Hall"),
        (228, "Everbinding Oath"),
        (229, "The Edge"),
        (230, "Footsteps in the Snow"),
        (231, "Oblivion"),
        (232, "The Decisive Battle"),
        (233, "The Warrens"),
        (234, "Forgotten by the Sun"),
        (235, "Riptide"),
        (236, "From the Ashes"),
        (237, "Answers"),
        (238, "Answers"),
        (239, "The Coil Tightens"),
        (240, "Answers"),
        (241, "Eternal Wind"),
        (242, "Battle on the Big Bridge"),
        (243, "Silver Tears"),
        (244, "Primogenitor"),
        (245, "Tricksome"),
        (246, "Aftermath"),
        (247, "Blind to the Dark"),
        (248, "Tumbling Down"),
        (249, "Hunger / The Reach of Darkness"),
        (250, "Four-Sided Circle"),
        (251, "Gateway to Paradise"),
        (252, "Sport of Kings"),
        (253, "Shuffle or Boogie"),
        (254, "Faith in Her Fury"),
        (255, "Unworthy"),
        (256, "The Tug of Fate"),
        (257, "To the Fore"),
        (258, "Chocobo Victory 1"),
        (259, "Chocobo Victory 2"),
        (260, "Chocobo Victory 3"),
        (261, "Drum Roll"),
        (262, "Magiteknical Difficulties"),
        (263, "The Corpse Hall"),
        (264, "Oblivion"),
        (265, "Thunder Rolls"),
        (266, "Through The Maelstorm"),
        (267, "Under the Weight"),
        (268, "Fallen Angel"),
        (269, "Primal Judgement"),
        (270, "Null BGM"),
        (271, "A Cold Wind"),
        (272, "Dragonsong"),
        (273, "Shelter"),
        (274, "Safety In Numbers"),
        (275, "Nobility Obliges"),
        (276, "Nobility Sleeps"),
        (277, "Solid"),
        (278, "Night in the Brume"),
        (279, "Against the Wind"),
        (280, "Black and White"),
        (281, "Melt"),
        (282, "Painted Foothills"),
        (283, "Painted Skies"),
        (284, "Melt"),
        (285, "Missing Pages"),
        (286, "The Silent Regard of Stars"),
        (287, "Melt"),
        (288, "Landlords"),
        (289, "Skylords"),
        (290, "Melt"),
        (291, "Lost in the Clouds"),
        (292, "Close to the Heavens"),
        (293, "Melt"),
        (294, "Order Yet Undeciphered"),
        (295, "Melt"),
        (296, "Paradise Found"),
        (297, "Homestead"),
        (298, "The Mushroomery"),
        (299, "Descent"),
        (300, "Like a Summer Rain"),
        (301, "Slumber Eternal"),
        (302, "Roar of the Wyrm"),
        (303, "Ink Long Dry"),
        (304, "Imagination"),
        (305, "Hallowed Halls"),
        (306, "Stigma"),
        (307, "Hallowed Halls"),
        (308, "Unbreakable"),
        (309, "Ominous Prognisticks"),
        (310, "The Hand That Gives The Rose"),
        (311, "Limitless Blue"),
        (312, "Heroes"),
        (313, "Contention"),
        (314, "Misconception"),
        (315, "The Heavens' Ward"),
        (316, "Stone and Steel"),
        (317, "For the Sky"),
        (318, "Inception"),
        (319, "Borderless"),
        (320, "The Dragon's Dirge"),
        (321, "Ultima"),
        (322, "What is Love?"),
        (323, "Sins of the Father, Sins of the Son"),
        (324, "Locus"),
        (325, "Unbending Steel"),
        (326, "Woe That Is Madness"),
        (327, "Metal"),
        (328, "When a Tree Falls"),
        (329, "Toll of the Bells"),
        (330, "All Saint's Wake"),
        (331, "Steel Reason"),
        (332, "Battle Theme"),
        (333, "Battle Theme #2"),
        (334, "Recollection"),
        (335, "The Kingdom of San d'Oria"),
        (336, "The Republic of Bastok"),
        (337, "The Federation of Windurst"),
        (338, "The Merry Wanderer Waltz"),
        (339, "Heavy Rain"),
        (340, "Coming Home"),
        (341, "Heroes Never Die"),
        (342, "Engage"),
        (343, "Jewel"),
        (344, "Torn from The Heavens"),
        (345, "Poison Ivy"),
        (346, "Upon the Rocks"),
        (347, "Aetherpause"),
        (348, "Voidal Manifest"),
        (350, "Brothers in Arms"),
        (351, "Nemesis"),
        (352, "The Dark's Kiss"),
        (353, "Aftermath"),
        (354, "The Corpse Hall"),
        (355, "Battle on the Big Bridge"),
        (356, "Spiral"),
        (357, "Calamity Unbound"),
        (358, "Prelude - Rebirth (2nd ver)"),
        (359, "The Kiss"),
        (360, "test"),
        (361, "Down the Up Staircase"),
        (362, "Dancing Calcabrina"),
        (363, "No Sound, No Scutter"),
        (364, "Piece of Mind"),
        (365, "Battle to the Death - Heavensward"),
        (366, "Fiend"),
        (367, "Starved"),
        (368, "The Ancient City"),
        (369, "Metal - Brute Justice Mode"),
        (370, "test"),
        (371, "Woe That is Madness"),
        (372, "Unbending Steel"),
        (373, "Heroes"),
        (374, "Battle to the Death - Heavensward"),
        (375, "Tenacity"),
        (376, "From the Ashes"),
        (377, "Faith in Her Fury"),
        (378, "Stone and Steel"),
        (379, "Primogenitor"),
        (380, "Hyper Rainbow Z"),
        (381, "Freedom"),
        (382, "Dragonsong"),
        (383, "Freefall"),
        (384, "Revenge of the Horde"),
        (385, "He Who Continues the Attack"),
        (386, "Apologies"),
        (387, "Holy Consult"),
        (388, "Bathed in Woodsin"),
        (389, "Emerald Labyrinth"),
        (390, "Enraptured"),
        (391, "Tears for Mor Dhona"),
        (392, "Blackbosom"),
        (393, "Teardrops in the Rain"),
        (394, "A Thousand Faces"),
        (395, "Freefall"),
        (396, "Good King Moggle Mog XII"),
        (397, "Locus"),
        (398, "Night in the Brume"),
        (399, "The Merry Wanderer Waltz"),
        (400, "Fragments of Forever"),
        (401, "Notice of Death"),
        (402, "Equilibrium"),
        (403, "The Gauntlet"),
        (404, "Ultima"),
        (405, "Grounded"),
        (406, "Revenge Twofold"),
        (407, "Bibliophobia"),
        (408, "Up at Dawn"),
        (409, "Fog of Phantom"),
        (410, "Blasphemous Experiment"),
        (411, "Exponential Entropy"),
        (412, "Mobius"),
        (413, "Rise"),
        (414, "Out of Time"),
        (415, "Equilibrium"),
        (416, "Mobius"),
        (417, "Infinity"),
        (418, "test"),
        (419, "Penultimania"),
        (420, "Another Brick"),
        (421, "Quicksand"),
        (422, "Promises"),
        (423, "Shadow of the Body"),
        (424, "Infinity"),
        (425, "Prelude - Discoveries"),
        (426, "Answers - Reprise"),
        (427, "Null BGM"),
        (428, "Prelude - Long March Home"),
        (429, "Stormblood - Credits"),
        (430, "Harmony"),
        (431, "With Giants Watching"),
        (432, "Cradle"),
        (433, "Impact"),
        (434, "Afterglow"),
        (435, "Looping in the Deepest Fringes"),
        (436, "Crimson Sunrise"),
        (437, "Crimson Sunset"),
        (438, "Looping in the Deepest Fringes"),
        (439, "Beyond The Wall"),
        (440, "Hope Forgotten"),
        (441, "Looping in the Deepest Fringes"),
        (442, "On High"),
        (443, "The Stone Remembers"),
        (444, "Looping in the Deepest Fringes"),
        (445, "Songs of Salt and Suffering"),
        (446, "Old Wounds"),
        (447, "Looping in the Deepest Fringes"),
        (448, "Liquid Flame"),
        (449, "Westward Tide"),
        (450, "Looping in the Deepest Fringes"),
        (451, "A Father's Pride"),
        (452, "A Mother's Pride"),
        (453, "Looping in the Deepest Fringes"),
        (454, "Drowning in the Horizon"),
        (455, "He Rises Above"),
        (456, "Looping in the Deepest Fringes"),
        (457, "Revolutions"),
        (458, "Revolutions"),
        (459, "Heroes of Stormblood"),
        (460, "The Measure of Our Reach"),
        (461, "The Measure of His Reach"),
        (462, "test"),
        (463, "Revolutions"),
        (464, "Cyan's Theme"),
        (465, "Far East of Eorzea"),
        (466, "Revelation"),
        (467, "Beauty's Wicked Wiles"),
        (468, "The Worm's Head"),
        (469, "The Worm's Tail"),
        (470, "Triumph"),
        (471, "Dawnbound"),
        (472, "The Open Box"),
        (473, "Most Unworthy"),
        (474, "Gates of the Moon"),
        (475, "Alienus"),
        (476, "Liberty or Death"),
        (477, "Their Deadly Mission"),
        (478, "Deception"),
        (479, "Deltascape"),
        (480, "Omega^2"),
        (481, "Decisions"),
        (482, "Final, Not Final"),
        (483, "Wing and a Prayer"),
        (484, "Wing and a Prayer"),
        (485, "Revolutions"),
        (486, "Prelude - Long March Home"),
        (487, "Prelude - Long March Home / Measure of His Reach"),
        (488, "Shell-Shocked"),
        (489, "Parting Ways"),
        (490, "Meteor"),
        (491, "Riot"),
        (492, "At Both Ends"),
        (493, "Riot"),
        (494, "Beauty's Wicked Wiles"),
        (495, "Procedamus in Peace"),
        (496, "Wizardly"),
        (497, "Victory"),
        (498, "Indomitable"),
        (499, "Beyond Redemption"),
        (500, "Rival Wings"),
        (501, "Locus"),
        (502, "Exponential Entropy"),
        (503, "Metal - Brute Justice Mode"),
        (504, "Far From Home"),
        (505, "The Worm's Tail"),
        (506, "Trisection"),
        (507, "Precipitous Combat"),
        (508, "Ultima's Transformation"),
        (509, "Victory"),
        (510, "Save / Load Screen"),
        (511, "Character Creation"),
        (512, "Protagonist's Theme"),
        (513, "Decisive Battle"),
        (514, "Background Story"),
        (515, "The Enemy Approaches"),
        (516, "Starlit Gateway"),
        (517, "Forever in Flames"),
        (518, "Keepers of the Lock"),
        (519, "Iroha"),
        (520, "Siren Song"),
        (521, "Answer on High"),
        (522, "Todoroki"),
        (523, "Amatsu Kaze"),
        (524, "Wicked Winds Whisper"),
        (525, "No Quarter"),
        (526, "Down Where Daemons Dwell"),
        (527, "Unbreakable - Duality"),
        (528, "The Phantom Train to Sigmascape"),
        (529, "The Decisive Battle"),
        (530, "Dancing Mad - Movement I"),
        (531, "Dancing Mad - Movement II"),
        (532, "Dancing Mad - Movement III"),
        (533, "Dancing Mad - Movement IV"),
        (534, "Final, Not Final"),
        (535, "Dancing Mad IV Hushed"),
        (536, "Amatsu Kaze"),
        (537, "Calling"),
        (538, "Pa-Paya Demastered"),
        (539, "Freedom"),
        (540, "Seven Hundred Seventy-Seven Whiskers"),
        (541, "Nightbloom"),
        (542, "Lunacy"),
        (543, "Wayward Daughter"),
        (544, "Fallen Angel (From Astral to Umbral)"),
        (545, "Primal Judgment (From Astral to Umbral)"),
        (546, "Under the Weight (From Astral to Umbral)"),
        (547, "Ultima (Orchestral Version)"),
        (548, "Savage of the Ancient Forest"),
        (549, "Proof of a Hero - Monster Hunter: World version"),
        (550, "Quest Complete! - Proof of a Hero version"),
        (551, "Earth Wind and Water"),
        (552, "Wayward Daughter"),
        (553, "World Map"),
        (554, "A Chapel"),
        (555, "Ascent"),
        (556, "The Mystery of Giruvegan"),
        (557, "Boss Theme"),
        (558, "Apoplexy"),
        (559, "Flash of Steel"),
        (560, "Victory"),
        (561, "Cornerstone of the New World - Astera"),
        (562, "Cornerstone of the New World - Astera"),
        (563, "Crown of the Ancient Tree"),
        (564, "Proof of a Hero - Monster Hunter: World version"),
        (565, "Deception"),
        (566, "Crimson Sunrise"),
        (567, "Crimson Sunset"),
        (568, "Looping in the Deepest Fringes"),
        (570, "Wasshoi, Wasshoi!"),
        (571, "Second Council Meeting - Tension"),
        (572, "Quest Failed"),
        (573, "Everywhere and Nowhere"),
        (574, "A Dream in Flight"),
        (575, "A Dream in Flight (2nd movement)"),
        (576, "Ending"),
        (577, "Unspoken"),
        (578, "Inner Recess"),
        (579, "Neverborn"),
        (580, "Starlight, Starbright"),
        (581, "Sunset"),
        (582, "Sunrise"),
        (583, "A Land Long Dead"),
        (584, "From Mud"),
        (585, "Battle"),
        (586, "eScape"),
        (587, "Heartless"),
        (588, "Sunrise"),
        (589, "From the Heavens"),
        (590, "Bedlam's Brink"),
        (591, "From the Heavens"),
        (592, "The Chase/Crazy Motorcycle"),
        (593, "Dangertek"),
        (604, "Broken Down"),
        (605, "Hammerhead"),
        (606, "Valse di Fantastica"),
        (607, "Relax and Reflect"),
        (608, "Daemons"),
        (609, "Prayer de LUNA"),
        (610, "Safe Haven"),
        (611, "Veiled in Black"),
        (612, "Horrors of the Night"),
        (613, "Apocalypsis Noctis"),
        (614, "A Quick Pit Stop"),
        (615, "Saint Ajora's Theme"),
        (616, "Poachers' Den"),
        (617, "Epilogue"),
        (618, "Staff Credits"),
        (619, "Brave Story"),
        (620, "Alma's Theme"),
        (621, "Intrigue"),
        (622, "Under the Stars"),
        (623, "Bloody Excrement"),
        (624, "Pressure (No. 1)"),
        (625, "Antipyretic"),
        (626, "A Man Consumed"),
        (627, "Descent"),
        (628, "Ultima's Perfection"),
        (629, "Final Struggle / Hall of Worship"),
        (630, "Nail of the Heavens"),
        (631, "Imperium"),
        (632, "The Garden of Ru'Hmet"),
        (633, "Onslaught"),
        (634, "Turmoil"),
        (635, "From the Dragon's Wake"),
        (636, "Prelude - Long March Home"),
        (637, "Horizons Calling"),
        (638, "The Merry Wanderer Waltz"),
        (639, "A Pall Most Murderous"),
        (640, "From the Dragon's Wake"),
        (641, "Doman Distractions"),
        (642, "Air Force One Victory"),
        (643, "Air Force One Fail"),
        (644, "Battle Theme 1.x"),
        (645, "Stormblood - Credits 2"),
        (646, "Tomorrow and Tomorrow"),
        (647, "Tomorrow and Tomorrow - Reprise"),
        (648, "A Better Tomorrow"),
        (649, "Tears in the Rain"),
        (650, "Dangerous Words"),
        (651, "High Treason"),
        (652, "More than Truth"),
        (653, "Paradisaical Predicaments"),
        (654, "Tomorrow and Tomorrow"),
        (655, "Tomorrow and Tomorrow"),
        (656, "Vamo' alla Flamenco"),
        (658, "The Lute"),
        (659, "The Dark Which Illuminates the World"),
        (660, "Knowledge Never Sleeps"),
        (661, "Indulgence"),
        (662, "Masquerade"),
        (663, "The Source"),
        (664, "Unchanging, Everchanging"),
        (665, "A World Divided"),
        (666, "The Quick Way"),
        (667, "Sands of Amber"),
        (668, "Sands of Blood"),
        (669, "Fierce and Free"),
        (670, "The Faerie Ring"),
        (671, "Civilizations"),
        (672, "A Hopeless Race"),
        (673, "Full Fathom Five"),
        (674, "Neath Dark Waters"),
        (675, "A Reason to Live"),
        (676, "No Greater Sorrow"),
        (677, "Rencounter"),
        (678, "Rencounter"),
        (679, "Rencounter"),
        (680, "Rencounter"),
        (681, "Rencounter"),
        (683, "What Angel Wakes Me"),
        (684, "Insanity"),
        (685, "Who Brings Shadow"),
        (686, "Invincible"),
        (687, "To Fire And Sword"),
        (688, "Figments"),
        (689, "Unwound"),
        (690, "Deep Down"),
        (691, "In The Belly Of The Beast"),
        (692, "Mortal Instants"),
        (693, "Shadows Withal"),
        (694, "A Long Fall"),
        (695, "Insatiable"),
        (696, "Blue Fields"),
        (697, "Force Your Way"),
        (698, "Landslide"),
        (699, "On Our Fates Alight"),
        (700, "What Angel Wakes Me"),
        (701, "Insanity"),
        (702, "Landslide"),
        (703, "Four-sided Circle"),
        (704, "Four-fold Knowing"),
        (705, "Shadowbringers - Credits"),
        (706, "Locus (The Primals)"),
        (707, "Tomorrow and Tomorrow"),
        (708, "Tomorrow and Tomorrow"),
        (709, "Tomorrow and Tomorrow"),
        (710, "Shattered"),
        (711, "Pain in Pleasure"),
        (712, "Such as it Is"),
        (713, "Null BGM"),
        (714, "The Darks' Kiss"),
        (715, "On Our Fates Alight"),
        (716, "Unmatching Pieces"),
        (717, "Blinding Indigo"),
        (718, "Starlight, de Chocobo"),
        (719, "The Garden's Gates"),
        (720, "The Mendicant's Relish"),
        (721, "Siren Song"),
        (722, "A Fine Air Forbiddeth"),
        (723, "Metal - Brute Justice Mode (The Primals)"),
        (724, "Stasis Loop"),
        (725, "Rise (The Primals)"),
        (726, "Moebius (Orchestral Version)"),
        (727, "The Grand Cosmos"),
        (728, "Invincible"),
        (729, "A Fierce Air Forceth"),
        (730, "Starved"),
        (731, "Imperium"),
        (732, "Significance (Nothing)"),
        (733, "City Ruins - Rays of Light"),
        (734, "Vague Hope"),
        (736, "Voice of no Return (Guitar)"),
        (737, "Alien Manifestation"),
        (738, "Song of the Ancients - Atonement"),
        (739, "Bipolar Nightmare"),
        (740, "Weight of the World - Prelude Version"),
        (741, "Crumbling Lies (Front)"),
        (742, "Ami"),
        (743, "Hopl's Dropple"),
        (744, "Gangos"),
        (745, "Pa-Paya Demastered"),
        (746, "Ultima (The Primals)"),
        (747, "Hearthward"),
        (748, "Insatiable (The Primals)"),
        (749, "Floundering in the Depths"),
        (750, "Twice Stricken"),
        (751, "Primal Angel"),
        (752, "Return to Oblivion"),
        (753, "Ultima (The Primals)"),
        (754, "Twice Stricken"),
        (755, "Rise of The White Raven (Orchestral Version)"),
        (756, "Horizons Calling"),
        (757, "Holy Consult"),
        (758, "When a Tree Falls"),
        (759, "A Sundering of Light"),
        (760, "Eternal Wind - Shadowbringers"),
        (761, "Shadowbringers"),
        (762, "Tomorrow and Tomorrow"),
        (763, "Dawn of a New Era"),
        (764, "Forever at Your Side"),
        (765, "The Isle of Endless Summer"),
        (766, "Watts's Anvil"),
        (767, "And Love You Shall Find"),
        (768, "To The Edge"),
        (769, "Echoes in the Dark"),
        (771, "To The Edge"),
        (772, "Wind on the Plains"),
        (773, "Discord: Imperial (Zodiac Age Version)"),
        (774, "Into the Fortress (Zodiac Age Version)"),
        (775, "Battle with an Esper (Zodiac Age Version)"),
        (776, "Life and Death (Zodiac Age Version)"),
        (777, "Where All Roads Lead"),
        (778, "To The Edge"),
        (779, "Discord: Imperial (Zodiac Age Version)"),
        (780, "Broken Heart"),
        (781, "City Ruins (Rays of Light) (Instrumental)"),
        (782, "Amusement Park"),
        (783, "Fortress of Lies"),
        (784, "Grandma (Destruction)"),
        (785, "End of the Unknown"),
        (
            786,
            "Torn From the Heavens/The Dark Colossus Destroys All (Medley)",
        ),
        (787, "Unrest (Zodiac Age Version)"),
        (788, "Hearthward"),
        (789, "Heavensward"),
        (790, "Nightbloom"),
        (791, "New Foundations"),
        (792, "The Black Wolf Stalks Again"),
        (793, "Gogo's Theme"),
        (794, "The Sochen Cave Palace (Zodiac Age Version)"),
        (795, "Giving Chase (Zodiac Age Edition)"),
        (796, "The Queen Awakens"),
        (797, "Shuffle or Boogie"),
        (798, "Freshly Glazed Porxie"),
        (799, "Don't Be Afraid"),
        (800, "The Legendary Beast (Shadowbringers)"),
        (801, "Promises to Keep"),
        (802, "The Extreme"),
        (803, "The Black Wolf Stalks Again"),
        (804, "Promises to Keep"),
        (805, "Lunar Whale (Shadowbringers)"),
        (806, "Treasured Memory"),
        (807, "In the Arms of War"),
        (808, "Wrath of the Harrier"),
        (809, "Skyrise"),
        (810, "Seven Flames"),
        (811, "In the Arms of War"),
        (812, "Exponential Entropy"),
        (813, "Four-fold Knowing"),
        (814, "Shuffle or Boogie"),
        (815, "Torn from the Heavens"),
        (816, "Mourning"),
        (817, "Emil (Despair)"),
        (819, "The Sound of the End"),
        (820, "The Sound of the End: 8bit"),
        (821, "Kainé (Final Fantasy Main Theme Version)"),
        (822, "Weight of the World"),
        (823, "Voice of no Return"),
        (824, "The Color of Depression"),
        (825, "Widespread Illness"),
        (826, "Possessed by Disease"),
        (827, "Faltering Prayer (Dawn Breeze)"),
        (829, "Endwalker"),
        (830, "Flow"),
        (831, "Flow (instrumental)"),
        (832, "Each Drop"),
        (833, "Answers (Piano Version)"),
        (834, "The Last Stand"),
        (835, "Heroes Forge Ahead"),
        (836, "Dynamis"),
        (837, "Spoken without End"),
        (838, "What Comes of Despair"),
        (839, "Shade's Delight"),
        (840, "Home Beyond the Horizon"),
        (841, "The Tale of the Star"),
        (842, "Neath Dark Waters (Scions & Sinners)"),
        (843, "Imagination (Duality)"),
        (844, "Answers"),
        (845, "The Ewer Brimmeth"),
        (846, "The Nautilus Knoweth"),
        (847, "The Day Will Come (Endwalker)"),
        (848, "Vibrant Voices"),
        (849, "Perfumed Eves"),
        (850, "Twilit Terraces"),
        (851, "The Labyrinth"),
        (852, "Dreams of Man"),
        (853, "Divine Words"),
        (854, "Prayers Repeated"),
        (855, "White Snow, Black Steel"),
        (856, "Black Steel, Cold Embers"),
        (857, "One Small Step"),
        (858, "Sky Unsundered"),
        (859, "Stars Long Dead"),
        (860, "Echoes in the Distance"),
        (861, "Close in the Distance (Instrumental)"),
        (862, "Close in the Distance"),
        (863, "Those We Can Yet Save"),
        (864, "Welcome to Our Town! (Endwalker)"),
        (865, "Unbowed"),
        (866, "Unbowed"),
        (867, "Unbowed"),
        (868, "Unbowed"),
        (869, "Battle 1 from FINAL FANTASY IV"),
        (870, "Endcaller"),
        (871, "Your Answer"),
        (872, "The Final Day"),
        (873, "With Hearts Aligned"),
        (874, "Tower of Zot (Endwalker)"),
        (875, "Garlemald Express"),
        (876, "As the Sky Burns"),
        (877, "Miracle Works"),
        (878, "The Aetherial Sea"),
        (879, "Of Countless Stars"),
        (880, "Carrots of Happiness"),
        (881, "eScape (Journeys Version)"),
        (882, "On Blade's Edge"),
        (883, "Finality"),
        (884, "Where Dæmons Abide"),
        (885, "Ancient Shackles"),
        (886, "Hic Svnt Leones"),
        (887, "Prelude - Tales"),
        (888, "Endwalker - Credits"),
        (889, "Endcaller"),
        (890, "Your Answer"),
        (891, "Hic Svnt Leones"),
        (892, "Roads Less Traveled"),
        (893, "Tremble"),
        (894, "Home Beyond the Horizon"),
        (895, "Roads Less Traveled"),
        (896, "Endwalker - Footfalls (Instrumental)"),
        (897, "From Below"),
        (898, "Answers"),
        (899, "Flow Together"),
        (900, "Down the Up Staircase"),
        (901, "Defender of the Realm"),
        (902, "Endwalker (short)"),
        (903, "A Gentleman to Walk with Me"),
        (904, "Somewhere in the World (Ambitions Writhe)"),
        (905, "Ink Long Dry (Piano Collections)"),
        (906, "Hippo Ridin'"),
        (907, "Revenge Twofold (Orchestral Version)"),
        (908, "Warming Up"),
        (909, "Festival of the Hunt (Endwalker)"),
        (910, "Run! (Endwalker)"),
        (911, "The Map Unfolds"),
        (912, "One Among Wonders"),
        (913, "Pilgrimage"),
        (914, "Radiance"),
        (915, "In the Balance"),
        (917, "The Final Day"),
        (918, "Thus Spoke Master PuPu"),
        (919, "Weight of the World (Prelude Version)"),
        (920, "The Heavens' Ward"),
        (921, "Heroes"),
        (922, "Freefall"),
        (923, "Contention"),
        (924, "Hallowed Halls"),
        (925, "Heavensward"),
        (926, "Dragonsong"),
        (927, "Primogenitor"),
        (928, "Sorrow and Loss (Endwalker)"),
        (929, "Cradle of Hope"),
        (930, "Battle with the Four Fiends (Buried Memory)"),
        (931, "A Quiet Moment"),
        (932, "Island Paradise"),
        (933, "Troian Beauty (Endwalker)"),
        (934, "FINAL FANTASY IV Battle 2 (Endwalker)"),
        (935, "To the Sun (Piano Collections)"),
        (936, "Desert Sun"),
        (937, "Silent Scream"),
        (938, "Scream"),
        (939, "Embers"),
        (940, "White Stone Black"),
        (941, "Battle with the Four Fiends (Buried Memory)"),
        (942, "White Stone Black"),
        (943, "Island Paradise"),
        (944, "To the Sun (Piano Collections)"),
        (945, "Desert Sun"),
        (946, "Inexorable"),
        (947, "Polygons of Inquiry"),
        (948, "Dreamwalker"),
        (949, "Forged in Crimson"),
        (950, "From The Heavens (Orchestral Version)"),
        (951, "Torn from the Heavens (Orchestral Version)"),
        (952, "Deep Blue"),
        (953, "Forbidden Land (Endwalker)"),
        (954, "Equilibrium (Pulse)"),
        (955, "Oblivion (Pulse)"),
        (956, "A Long Fall (Pulse)"),
        (957, "Neath Dark Waters (Pulse)"),
        (958, "Favor"),
        (959, "Rhythm of the Realm"),
        (960, "Dedicated to Moonlight"),
        (961, "Forged in Crimson"),
        (962, "Deltascape"),
        (963, "Heartless"),
        (964, "eScape"),
        (965, "Another Moon"),
        (966, "Voidcast Savior"),
        (967, "Battle 2 from FINAL FANTASY III"),
        (968, "Subterranean Sanctuary"),
        (969, "The Land Reborn"),
        (970, "Pom from the Heavens"),
        (971, "Starsbreath"),
        (972, "Crimson Sunset"),
        (973, "Storm of Blood"),
        (974, "Crimson Rise"),
        (975, "One Amongst the Weary"),
        (976, "Fleeting Moment"),
        (977, "Athena, the Tireless One"),
        (978, "Ultima's Perfection (Endwalker)"),
        (979, "Voidcast Savior"),
        (980, "Athena, the Tireless One"),
        (981, "Crimson Sunset"),
        (982, "Crimson Rise"),
        (983, "The Land Reborn"),
        (984, "Pom from the Heavens"),
        (985, "Dreams Aloft"),
        (986, "A Gentleman to Walk with Me"),
        (987, "FINAL FANTASY IV: The Final Battle (Endwalker)"),
        (988, "The Red Wings (Endwalker)"),
        (989, "Kingdom of Baron (Endwalker)"),
        (990, "O Speaker, Slumber"),
        (991, "O Hunter, Rejoice"),
        (992, "Fair Winds to Guide"),
        (993, "Course Uncharted"),
        (994, "Myths of the Realm"),
        (995, "FINAL FANTASY IV: The Final Battle (Endwalker)"),
        (996, "O Speaker, Slumber"),
        (997, "O Hunter, Rejoice"),
        (998, "Prelude - Tales"),
        (999, "Endwalker - Credits 2"),
        (20001, "Tonitrua ex Machina"),
        (20002, "Idylls of the Empire"),
        (20003, "Forevermore - The Grand Duchy of Rosaria"),
        (20004, "Before the Storm - Caer Norvent"),
        (20005, "The State of the Realm"),
        (20006, "Who I Really Am"),
        (20007, "Away (Refrain)"),
        (20008, "To Sail Forbidden Seas"),
        (20009, "Find the Flame"),
        (20010, "Land of Eikons"),
        (20011, "Find the Flame"),
        (20012, "Everybody Falls (Fall Guys Theme)"),
        (20013, "Sir Falls-A-Lot (William Fell)"),
        (20014, "Fall 'N' Roll"),
        (20015, "Clumsy Shuffle"),
        (20016, "Fall for the Queen Bean"),
        (20017, "Final Fall"),
        (20020, "Didn't Fall! (You Win)"),
        (20021, "Everybody Falls (Fall Guys Theme)"),
        (20023, "Dawntrail"),
        (20024, "Dawntrail (Instrumental)"),
        (20025, "Smile"),
        (20027, "In Dawn's Embrace"),
        (20028, "Coffee Break"),
        (20029, "For Hope and Happiness"),
        (20030, "Cast Stones in Shadow"),
        (20031, "Hearts Tread and Trampled"),
        (20032, "Fond Farewells"),
        (20033, "Taco Delight"),
        (20034, "Etched in Memory"),
        (20035, "Fun and Games"),
        (20036, "Fleeting Life"),
        (20037, "Unforgettable Sorrow"),
        (20038, "Broken Spell, Healed Hearts"),
        (20039, "Prima Vista Orchestra"),
        (20040, "The Fateful Hour"),
        (20041, "Sword of Fury"),
        (20042, "Thy Warmth"),
        (20043, "Something to Protect"),
        (20045, "Morrow's Might"),
        (20046, "Morrow's Magic"),
        (20047, "Starless Skyline"),
        (20048, "Windswept Echoes"),
        (20049, "Windswept Whispers"),
        (20050, "Of Glittering Wings"),
        (20051, "Of Glittering Baubles"),
        (20052, "Emerald under Sapphire"),
        (20053, "Skybound Emerald"),
        (20054, "Ceruleum Smoke at High Noon"),
        (20055, "Ceruleum Embers by Dusk"),
        (20056, "Flash in the Dark"),
        (20057, "Crash in the Dark"),
        (20058, "Bygone Serenity"),
        (20059, "Echoes of Memory"),
        (20060, "Tantalus's Theme (Dawntrail)"),
        (20061, "Tantalus's Theme (Dawntrail)"),
        (20062, "Pastoral Pleasures"),
        (20063, "Life Bound by Honor"),
        (20064, "Desertwalkers"),
        (20065, "Blade's Exaltation"),
        (20066, "Blade's Exaltation"),
        (20067, "Blade's Exaltation"),
        (20068, "Blade's Exaltation"),
        (20069, "Blade's Exaltation"),
        (20071, "Faerie Battle"),
        (20072, "The Skyruin"),
        (20073, "Seeking Purpose"),
        (20074, "Paved in Solitude"),
        (20075, "Paved with Resolve"),
        (20076, "Punutiy Crossing"),
        (20077, "Empyrean Peak"),
        (20078, "Lost in the Deep"),
        (20079, "In Fulgur and Fire"),
        (20080, "Anatomy of Existence"),
        (20081, "A Trail Unending"),
        (20082, "Blessings on the Bluffs"),
        (20083, "Court Jesters (Dawntrail)"),
        (20084, "Roads Forsaken"),
        (20085, "Pathmaker"),
        (20086, "Prelude - A Westward Journey"),
        (20087, "Dawntrail - Credits"),
        (20088, "The Ring's Reprieve"),
        (20089, "It's Showtime!"),
        (20090, "Bee My Honey"),
        (20091, "Burning Souls"),
        (20092, "Give It All"),
        (20093, "A Risky Bet"),
        (20094, "Bright Bustle"),
        (20095, "The Skyruin"),
        (20096, "Seeking Purpose"),
        (20097, "Battle 1 from FINAL FANTASY IX"),
        (20098, "Give It All"),
        (20099, "Return to Oblivion (Scions & Sinners: Band)"),
        (20100, "Smile"),
        (20101, "Faerie Battle"),
        (20102, "Smile"),
        (20103, "Cast Stones in Shadow"),
        (20105, "The Extreme (Shadowbringers)"),
        (20106, "The Travel Agency (Dawntrail)"),
        (20107, "Winter's Warm Boughs"),
        (20108, "Unbroken Vessels"),
        (20109, "Paved in Solitude"),
        (20110, "Hunger"),
        (20112, "Pulper of Inquiry"),
        (20114, "Shadow Lord"),
        (20115, "Depths of the Soul"),
        (20116, "Battle in the Dungeon"),
        (20117, "Battle in the Dungeon #3"),
        (20118, "Tu'Lia"),
        (20119, "Battle Theme from FINAL FANTASY XI"),
        (20120, "Fighters of the Crystal"),
        (20121, "Castle Zvahl"),
        (20122, "Awakening"),
        (20123, "Vana'diel March"),
        (20124, "The Grand Duchy of Jeuno"),
        (20125, "Hopelessness"),
        (20126, "Sometime, Somewhere"),
        (20127, "Voyager"),
        (20128, "Vana'diel March #2"),
        (20129, "The Forgotten City - Tavnazian Safehold"),
        (20130, "The Big One"),
        (20131, "Celestial Thunder"),
        (20132, "Anxiety"),
        (20133, "Shadow Lord"),
        (20134, "The Legendary Beast (Shadowbringers)"),
        (20135, "Footsteps in the Snow"),
        (20136, "A Sundering of Light"),
        (20137, "Promises to Keep"),
        (20138, "Dawntrail"),
        (20139, "Jeuno (Starlight Celebration)"),
        (20141, "Ride the Rhythm"),
        (20142, "Ride the Rhythm"),
        (20143, "Ride the Rhythm"),
        (20144, "Ride the Rhythm"),
        (20145, "Ride the Rhythm"),
        (20146, "Ride the Rhythm"),
        (20147, "Back to the Drawing Board"),
        (20148, "Not Afraid"),
        (20149, "Unleashed"),
        (20150, "Peerless"),
        (20152, "Roses of May (Dawntrail)"),
        (20153, "Find the Princess (Dawntrail)"),
        (20154, "I Am the Sea"),
        (20155, "Roses of May (Dawntrail)"),
        (20156, "Unleashed"),
        (20157, "Home at Heart"),
        (20158, "Garden Relics"),
        (20159, "A Tonberry's Tears"),
        (20160, "Aftermath"),
        (20161, "Shadow of the Body"),
        (20162, "Far From Home"),
        (20163, "Town Theme (Dawntrail)"),
        (20164, "FINAL FANTASY V: Battle 1 (Dawntrail)"),
        (20165, "A New World (Dawntrail)"),
        (20166, "Exdeath's Castle (Dawntrail)"),
        (20167, "FINAL FANTASY V: Battle 1 (Dawntrail)"),
        (20168, "Garden Relics"),
        (20169, "Stargazers"),
        (20170, "Carrots of Happiness (Forge Ahead)"),
        (20171, "Hey, Cid!"),
        (20172, "Battle 1 from FINAL FANTASY IV"),
        (20173, "The Airship"),
        (20174, "Carrots of Passion"),
        (20175, "Stargazers"),
        (20176, "Ride the Rhythm"),
        (20177, "So Many Tasty Slices!"),
        (20180, "Radiant Cry of Life"),
        (20181, "Dreams Hereafter"),
        (20182, "Base Camp (Day)"),
        (20183, "Kunafa, Windsong Village - Plenty (Day)"),
        (20184, "Careful Ruminations"),
        (20185, "White Wraith"),
        (20186, "Moment of Peace"),
        (20187, "The Storm Abates"),
        (20188, "The Beauty of Nature"),
        (20189, "Kunafa, Windsong Village - Plenty (Day)"),
        (20190, "The Promise of Tomorrow"),
        (20195, "Fall into Forever"),
        (20196, "Blade Unbroken"),
        (20197, "Mind Unclouded"),
        (20198, "Coming to Know You"),
        (20199, "FINAL FANTASY IX: The Final Battle (Dawntrail)"),
        (20200, "FINAL FANTASY IX: The Final Battle (Dawntrail)"),
        (20201, "Remembrance"),
        (20202, "FINAL FANTASY IX: The Final Battle (Dawntrail)"),
        (20203, "Snowline Rollick"),
        (20204, "Rays of Devotion"),
        (20205, "A Long Fall (Scions & Sinners: Piano)"),
        (20206, "Shadows Withal (Scions & Sinners: Piano)"),
        (
            20207,
            "What Angel Wakes Me (Scions & Sinners: Instrumental)",
        ),
        (20208, "Invincible (Scions & Sinners: Piano)"),
        (20209, "A Long Fall (Scions & Sinners: Band)"),
        (20210, "Shadowbringers"),
        (20211, "What Once Was (Forge Ahead)"),
        (20212, "Civilizations (Pulse Vol. 2)"),
        (20213, "Insatiable (Pulse Vol. 2)"),
        (20214, "Rays of Devotion"),
        (20215, "Kaleidoscope"),
        (20216, "Affection Confections"),
        (20217, "Flavors of the Heart"),
        (20218, "A Heartfelt Finish"),
        (20219, "Ronfaure"),
        (20220, "Tough Battle"),
        (20221, "Tough Battle #2"),
        (20222, "Eald'narche"),
        (20223, "Belief"),
        (20224, "Despair (Memoro de la S^tono)"),
        (20225, "Jeweled Boughs"),
        (20227, "Recollection"),
        (20228, "Hidden Truths"),
        (20229, "Paved in Solitude"),
        (20230, "Turmoil"),
        (20231, "Paved with Resolve"),
        (20232, "Paved with Resolve"),
        (20233, "Dark City Treno (Dawntrail)"),
        (20234, "Sweet Dreamer's Melody"),
        (20235, "FINAL FANTASY IX: Battle 2 (Dawntrail)"),
        (20236, "FINAL FANTASY IX: Battle 1 (Dawntrail)"),
        (20237, "Fanfare from FINAL FANTASY IX"),
        (20238, "Sinister"),
        (20239, "The Mirror"),
        (20240, "Absolute Tyranny"),
        (20241, "Everything Burns"),
        (20242, "The Arcadion"),
        (20243, "Absolute Tyranny"),
        (20244, "FINAL FANTASY IX: Battle 2 (Dawntrail)"),
        (20245, "Worthy Pursuits"),
        (20246, "What Moves the Heart"),
        (20247, "Worthy Pursuits"),
        (20248, "What Moves the Heart"),
        (20249, "The Uncharted Road"),
        (20250, "The Arcadion"),
        (20251, "Midgar Expressway (Final Fantasy VII REMAKE)"),
        (20254, "Dungeon (Dawntrail)"),
        (20255, "Sealed Away (Dawntrail)"),
        (20256, "Fleeting Rays"),
        (20260, "To the North Mountain (Dawntrail)"),
        (20261, "To the North Mountain (Dawntrail)"),
        (20263, "FINAL FANTASY V: The Final Battle (Dawntrail)"),
        (20264, "Untested Voyager"),
        (20265, "The Federation of Windurst"),
        (20266, "Feast of the Ladies"),
        (20267, "Bustle of the Capital"),
        (20268, "Fated Strife -Besieged-"),
        (20269, "Vana'diel March #4"),
        (20270, "Forbidden Seal"),
        (20271, "Ragnarok"),
        (20272, "Gates of Paradise - The Garden of Ru'Hmet"),
        (20273, "A Realm of Emptiness"),
        (20274, "Shinryu"),
        (20275, "The Wyrm Who Would Be King"),
        (20276, "Fifth Ode: A Time for Prayer"),
        (20277, "Happily Ever After"),
        (20278, "One Last Time"),
        (20279, "Second Ode: Distant Promises"),
        (20280, "Main Theme from FINAL FANTASY XI"),
        (20282, "Prelude - A Westward Journey"),
        (20283, "FINAL FANTASY V: The Final Battle (Dawntrail)"),
        (20284, "FINAL FANTASY IX: Battle 2"),
        (20288, "Landscaping"),
        (20289, "Dancing Mad - Movement I"),
        (20290, "Dancing Mad - Movement II"),
        (20291, "Dancing Mad - Movement III"),
        (20292, "Dancing Mad - Movement IV"),
        (20293, "A Battle Decisively"),
        (20294, "Dancing Mad (Distant Worlds)"),
        (20295, "Starkest Scale"),
        (20296, "Fiercest Fang"),
        (20297, "Swiftest Wing"),
        (20298, "Starkest Scale"),
        (20299, "Welcome to the Gold Saucer"),
        (20300, "Let the Battles Begin!"),
        (20301, "Fight On!"),
        (20304, "Fight On!"),
        (20306, "Kaleidoscope"),
        (20307, "The Uncharted Road"),
        (20308, "Landscaping"),
        (20309, "Prelude - A Westward Journey"),
        (20310, "Carrots of Brilliance"),
        (20311, "Recollection"),
    ])
});

fn get_define_dict(conn: &mut Connection) -> Result<HashMap<String, i32>> {
    let mut res = HashMap::new();

    let mut statement =
        conn.prepare("SELECT Text,DefineValue FROM QuestSystemDefine WHERE Text<>''")?;
    let query_defines = statement.query_map([], |row| Ok((row.get(0)?, row.get(1)?)))?;

    for row in query_defines {
        let (key, val) = row?;
        res.insert(key, val);
    }

    statement = conn.prepare("SELECT Text,DefineValue FROM EventSystemDefine WHERE Text<>''")?;
    let query_event = statement.query_map([], |row| Ok((row.get(0)?, row.get(1)?)))?;

    for row in query_event {
        let (key, val) = row?;
        res.insert(key, val);
    }

    Ok(res)
}
