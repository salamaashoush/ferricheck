package provider

import (
	"context"
	"fmt"
	"net/http"
	"net/url"

	"github.com/hashicorp/terraform-plugin-framework/datasource"
	"github.com/hashicorp/terraform-plugin-framework/datasource/schema"
	"github.com/hashicorp/terraform-plugin-framework/types"
)

// ── organization ──

type organizationDataSource struct{ dataClientHolder }

func newOrganizationDataSource() datasource.DataSource { return &organizationDataSource{} }

type organizationModel struct {
	ID   types.String `tfsdk:"id"`
	Slug types.String `tfsdk:"slug"`
	Name types.String `tfsdk:"name"`
	Plan types.String `tfsdk:"plan"`
}

func (d *organizationDataSource) Metadata(_ context.Context, req datasource.MetadataRequest, resp *datasource.MetadataResponse) {
	resp.TypeName = req.ProviderTypeName + "_organization"
}

func (d *organizationDataSource) Schema(_ context.Context, _ datasource.SchemaRequest, resp *datasource.SchemaResponse) {
	resp.Schema = schema.Schema{
		Description: "The organization the provider manages.",
		Attributes: map[string]schema.Attribute{
			"id":   schema.StringAttribute{Computed: true, Description: "Its id."},
			"slug": schema.StringAttribute{Computed: true, Description: "Its slug."},
			"name": schema.StringAttribute{Computed: true, Description: "Its name."},
			"plan": schema.StringAttribute{Computed: true, Description: "The plan it is on."},
		},
	}
}

func (d *organizationDataSource) Read(ctx context.Context, _ datasource.ReadRequest, resp *datasource.ReadResponse) {
	var found struct {
		ID   string `json:"id"`
		Slug string `json:"slug"`
		Name string `json:"name"`
		Plan string `json:"plan"`
	}
	if err := d.client.do(ctx, http.MethodGet, d.client.orgPath(""), nil, &found); err != nil {
		resp.Diagnostics.AddError("Could not read the organization", err.Error())
		return
	}
	resp.Diagnostics.Append(resp.State.Set(ctx, organizationModel{
		ID:   types.StringValue(found.ID),
		Slug: types.StringValue(found.Slug),
		Name: types.StringValue(found.Name),
		Plan: types.StringValue(found.Plan),
	})...)
}

// ── project ──

type projectDataSource struct{ dataClientHolder }

func newProjectDataSource() datasource.DataSource { return &projectDataSource{} }

type projectModel struct {
	ID          types.String `tfsdk:"id"`
	Slug        types.String `tfsdk:"slug"`
	Name        types.String `tfsdk:"name"`
	Description types.String `tfsdk:"description"`
	URL         types.String `tfsdk:"url"`
}

func (d *projectDataSource) Metadata(_ context.Context, req datasource.MetadataRequest, resp *datasource.MetadataResponse) {
	resp.TypeName = req.ProviderTypeName + "_project"
}

func (d *projectDataSource) Schema(_ context.Context, _ datasource.SchemaRequest, resp *datasource.SchemaResponse) {
	resp.Schema = schema.Schema{
		Description: "A project of the organization, by its slug.",
		Attributes: map[string]schema.Attribute{
			"slug":        schema.StringAttribute{Required: true, Description: "The project's slug."},
			"id":          schema.StringAttribute{Computed: true, Description: "Its id."},
			"name":        schema.StringAttribute{Computed: true, Description: "Its name."},
			"description": schema.StringAttribute{Computed: true, Description: "What it is for."},
			"url":         schema.StringAttribute{Computed: true, Description: "Its page in the web app."},
		},
	}
}

func (d *projectDataSource) Read(ctx context.Context, req datasource.ReadRequest, resp *datasource.ReadResponse) {
	var model projectModel
	resp.Diagnostics.Append(req.Config.Get(ctx, &model)...)
	if resp.Diagnostics.HasError() {
		return
	}
	var found struct {
		ID          string `json:"id"`
		Slug        string `json:"slug"`
		Name        string `json:"name"`
		Description string `json:"description"`
		URL         string `json:"url"`
	}
	if err := d.client.do(ctx, http.MethodGet, d.client.projectPath(model.Slug.ValueString(), ""), nil, &found); err != nil {
		resp.Diagnostics.AddError("Could not read the project", err.Error())
		return
	}
	model.ID = types.StringValue(found.ID)
	model.Slug = types.StringValue(found.Slug)
	model.Name = types.StringValue(found.Name)
	model.Description = types.StringValue(found.Description)
	model.URL = types.StringValue(found.URL)
	resp.Diagnostics.Append(resp.State.Set(ctx, model)...)
}

// ── location ──

type locationDataSource struct{ dataClientHolder }

func newLocationDataSource() datasource.DataSource { return &locationDataSource{} }

type locationDataModel struct {
	ID      types.String `tfsdk:"id"`
	Slug    types.String `tfsdk:"slug"`
	Name    types.String `tfsdk:"name"`
	Region  types.String `tfsdk:"region"`
	Private types.Bool   `tfsdk:"private"`
	Status  types.String `tfsdk:"status"`
}

func (d *locationDataSource) Metadata(_ context.Context, req datasource.MetadataRequest, resp *datasource.MetadataResponse) {
	resp.TypeName = req.ProviderTypeName + "_location"
}

func (d *locationDataSource) Schema(_ context.Context, _ datasource.SchemaRequest, resp *datasource.SchemaResponse) {
	resp.Schema = schema.Schema{
		Description: "A location checks may run from, the organization's own or one the server offers, by its slug.",
		Attributes: map[string]schema.Attribute{
			"slug":    schema.StringAttribute{Required: true, Description: "The location's slug."},
			"id":      schema.StringAttribute{Computed: true, Description: "Its id, which checks name it by."},
			"name":    schema.StringAttribute{Computed: true, Description: "Its name."},
			"region":  schema.StringAttribute{Computed: true, Description: "Where it is."},
			"private": schema.BoolAttribute{Computed: true, Description: "Whether it is the organization's own."},
			"status":  schema.StringAttribute{Computed: true, Description: "Whether its runners are online."},
		},
	}
}

func (d *locationDataSource) Read(ctx context.Context, req datasource.ReadRequest, resp *datasource.ReadResponse) {
	var model locationDataModel
	resp.Diagnostics.Append(req.Config.Get(ctx, &model)...)
	if resp.Diagnostics.HasError() {
		return
	}
	type location struct {
		ID      string `json:"id"`
		Slug    string `json:"slug"`
		Name    string `json:"name"`
		Region  string `json:"region"`
		Private bool   `json:"private"`
		Status  string `json:"status"`
	}
	all, err := list[location](ctx, d.client, d.client.orgPath("/locations"))
	if err != nil {
		resp.Diagnostics.AddError("Could not list the locations", err.Error())
		return
	}
	for _, found := range all {
		if found.Slug != model.Slug.ValueString() {
			continue
		}
		model.ID = types.StringValue(found.ID)
		model.Name = types.StringValue(found.Name)
		model.Region = types.StringValue(found.Region)
		model.Private = types.BoolValue(found.Private)
		model.Status = types.StringValue(found.Status)
		resp.Diagnostics.Append(resp.State.Set(ctx, model)...)
		return
	}
	resp.Diagnostics.AddError("No such location",
		fmt.Sprintf("the organization reaches no location called %s", url.PathEscape(model.Slug.ValueString())))
}
